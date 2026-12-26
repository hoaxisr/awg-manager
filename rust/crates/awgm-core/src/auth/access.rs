//! Вход паролем, выход, ключ API и настройки входа (B1–B7, Q6): то, что стоит за ручками HTTP.

use std::convert::Infallible;
use std::fmt::Display;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use awgm_proto::error::Code;
use awgm_store::{Changed, StoreHandle, UpdateError};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::sync::watch;
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::kdf::Kdf;
use super::limit::{Attempt, ClientKey, Peer, RouterAttempt, RouterDenied, RouterFails};
use super::router::{self, RouterVerdict};
use super::session::{Method, Sessions, Who};
use super::shadow::{self, Checked, ShadowFiles};
use super::{Auth, client_closed, key_hash, too_many};
use crate::bus::{Bus, Event, Resource};
use crate::data::{self, AuthSettings, CoreData};
use crate::http::ApiError;
use crate::log;
use crate::ndms::facade::{Lockout, Ndms};

/// Задержка ответа на засчитанный отказ (B4).
pub const FAIL_DELAY: Duration = Duration::from_millis(300);

const LOGIN_MAX: usize = 64;
/// Счёт SHA-crypt растёт с длиной пароля квадратично.
const PASSWORD_MAX: usize = 256;

/// Логин, пароль и способ — уже в пределах длины: иначе их не создать.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    login: String,
    #[serde(deserialize_with = "secret")]
    password: Zeroizing<String>,
    method: Method,
}

fn secret<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<String>, D::Error> {
    String::deserialize(d).map(Zeroizing::new)
}

impl Credentials {
    /// Отказ — без текста serde: он повторил бы присланное.
    pub fn parse(b: &[u8]) -> Result<Credentials, ApiError> {
        let fits = |s: &str, max| (1..=max).contains(&s.len());
        let c = serde_json::from_slice::<Credentials>(b).ok().filter(|c| fits(&c.login, LOGIN_MAX) && fits(&c.password, PASSWORD_MAX));
        c.ok_or_else(|| {
            let text = format!("нужно тело {{\"login\", \"password\", \"method\"}}: логин до {LOGIN_MAX} байт, пароль до {PASSWORD_MAX}, способ — router или entware");
            ApiError::new(Code::InvalidBody, text)
        })
    }
}

/// Правка раздела `auth`; срок вне пределов не разбирается.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AuthEdit {
    #[serde(deserialize_with = "data::ttl_hours")]
    session_ttl_hours: u16,
}

/// Раздел `auth` наружу: вместо хэша ключа — выпущен ли он.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthView {
    session_ttl_hours: u16,
    api_key: bool,
}

#[derive(Serialize)]
pub struct Status {
    authenticated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    who: Option<Who>,
    methods: Vec<Method>,
}

#[derive(Clone)]
pub struct Access {
    pub auth: Auth,
    kdf: Kdf,
    ndms: Ndms,
    files: ShadowFiles,
    bus: Bus,
    router: Arc<Mutex<Router>>,
    /// Почему пароль не проверяется, по `Method`: в журнале это уже есть. Проверенный пароль, пусть и неверный, —
    /// снова ничего.
    unchecked: Arc<Mutex<[Option<String>; 2]>>,
    /// Секунды `CLOCK_BOOTTIME`.
    boot: fn() -> u64,
}

struct Router {
    fails: RouterFails,
    /// Приёмник держит каждый начатый обмен; `None` — ядро останавливается, новых нет.
    busy: Option<watch::Sender<()>>,
}

enum Refusal {
    /// Пароль проверен и не подошёл: отказ клиента.
    Counted(ApiError),
    /// До ответа о пароле не дошло: клиент ни при чём.
    Unchecked(ApiError),
}

/// Ждёт работу, которую обрыв клиента не отменяет.
async fn detached<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> T {
    tokio::spawn(f).await.expect("задача не отменяется и не паникует")
}

fn hours(n: u16) -> Duration {
    Duration::from_secs(u64::from(n) * 3600)
}

impl Access {
    /// `state` — файл сессий и отказов роутера. Нужен tokio-рантайм.
    pub fn open(state: PathBuf, files: ShadowFiles, ndms: Ndms, store: StoreHandle<CoreData>, bus: Bus, boot: fn() -> u64) -> Access {
        let ttl = hours(store.get().settings.auth.session_ttl_hours);
        let (sessions, stamps) = Sessions::load(state, ttl, boot);
        let router = Router { fails: RouterFails::restore(stamps, boot()), busy: Some(watch::Sender::new(())) };
        Access { auth: Auth::new(sessions, store), kdf: Kdf::new(), ndms, files, bus, router: Arc::new(Mutex::new(router)), unchecked: Arc::default(), boot }
    }

    /// Токен новой сессии. Проверка и запись её исхода идут своей задачей: ушедший клиент не отменяет ни
    /// отказа, который засчитал роутер, ни своего.
    pub async fn login(&self, peer: &Peer, c: Credentials, presented: &[&str]) -> Result<(Who, String), ApiError> {
        let key = ClientKey::of(peer);
        let attempt = self.auth.clients().begin(key, Instant::now()).map_err(too_many)?;
        let who = Who { login: c.login.clone(), method: c.method };
        let method = match c.method {
            Method::Router => "router",
            Method::Entware => "entware",
        };
        let from = format!("вход: способ {method}, клиент {}", peer.remote.ip().to_canonical());
        detached(self.clone().check(attempt, key, from, c)).await?;
        let sessions = &self.auth.sessions;
        let old = presented.iter().copied().find(|t| sessions.peek(t).is_some());
        Ok((who.clone(), sessions.create(who, old)))
    }

    /// `from` — начало строк журнала: логина в них нет.
    async fn check(self, attempt: Attempt, key: ClientKey, from: String, c: Credentials) -> Result<(), ApiError> {
        let Credentials { login, mut password, method } = c;
        let password = Zeroizing::new(std::mem::take(&mut *password).into_bytes());
        let checked = match method {
            Method::Router => self.by_router(key, &from, &login, password).await,
            Method::Entware => self.by_entware(&from, login, password).await,
        };
        if !matches!(checked, Err(Refusal::Unchecked(_))) {
            self.unchecked()[method as usize] = None;
        }
        match checked {
            Ok(()) => {
                log::info(format_args!("{from}: пароль принят"));
                self.auth.clients().succeeded(attempt);
                Ok(())
            }
            Err(Refusal::Counted(e)) => {
                log::warn(format_args!("{from}: отказ: {}", e.message()));
                if self.auth.clients().failed(attempt, Instant::now()) {
                    client_closed(&from);
                }
                tokio::time::sleep(FAIL_DELAY).await;
                Err(e)
            }
            Err(Refusal::Unchecked(e)) => Err(e),
        }
    }

    async fn by_entware(&self, from: &str, login: String, password: Zeroizing<Vec<u8>>) -> Result<(), Refusal> {
        match self.kdf.shadow(self.files.clone(), login, password).await {
            Checked::Ok => Ok(()),
            Checked::Rejected => Err(wrong()),
            Checked::Weak => Err(Refusal::Counted(ApiError::new(Code::WeakPassword, "пароль по умолчанию: задайте свой командой passwd"))),
            Checked::Unavailable => {
                self.not_checked(Method::Entware, from, &"базы учёток Entware не читаются");
                Err(Refusal::Unchecked(ApiError::new(Code::EntwareUnavailable, "учётные записи Entware недоступны")))
            }
        }
    }

    async fn by_router(&self, key: ClientKey, from: &str, login: &str, password: Zeroizing<Vec<u8>>) -> Result<(), Refusal> {
        let unavailable = |why: &dyn Display| {
            self.not_checked(Method::Router, from, why);
            Refusal::Unchecked(ApiError::new(Code::RouterUnavailable, "роутер не смог проверить пароль"))
        };
        let http = self.ndms.http_config().await.map_err(|e| unavailable(&e))?;
        let ip = self.ndms.lan_address().await.map_err(|e| unavailable(&e))?.ok_or_else(|| unavailable(&"у Bridge0 нет адреса"))?;
        // `busy` отпускается последним: после записи исхода.
        let (attempt, mut busy) = self.begin_exchange(key, from, &http.lockout)?;
        let stop = async {
            let _ = busy.changed().await;
        };
        let verdict = router::verify(SocketAddr::from((ip, http.port)), login, password, &self.kdf, stop).await;
        self.end_exchange(attempt, key, from, &http.lockout, &verdict);
        match verdict {
            RouterVerdict::Ok => Ok(()),
            RouterVerdict::Invalid => Err(wrong()),
            RouterVerdict::Unavailable(why) | RouterVerdict::Unsure(why) => Err(unavailable(&why)),
            RouterVerdict::Stopped => Err(stopping()),
        }
    }

    /// Одна строка, пока причина та же: такие попытки клиенту не считаются, и журнал рос бы без предела.
    fn not_checked(&self, method: Method, from: &str, why: &dyn Display) {
        let why = Some(why.to_string());
        let told = &mut self.unchecked()[method as usize];
        if *told != why {
            log::error(format_args!("{from}: пароль не проверен: {}", why.as_deref().unwrap_or_default()));
            *told = why;
        }
    }

    fn unchecked(&self) -> MutexGuard<'_, [Option<String>; 2]> {
        self.unchecked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin_exchange(&self, key: ClientKey, from: &str, policy: &Lockout) -> Result<(RouterAttempt, watch::Receiver<()>), Refusal> {
        let mut r = self.router();
        let Some(busy) = r.busy.as_ref().map(watch::Sender::subscribe) else {
            return Err(stopping());
        };
        let now = (self.boot)();
        let attempt = r.fails.begin(key, policy, now).map_err(|e| {
            router_closed(&mut r.fails, key, from, policy, now);
            Refusal::Unchecked(match e {
                RouterDenied::Wait(d) => too_many(d),
                // `reason` — для панели: повтор здесь не поможет, пока не сменят политику.
                RouterDenied::NoBudget => ApiError::new(Code::RouterUnavailable, "политика блокировки роутера не оставляет попыток")
                    .with_details(serde_json::json!({ "reason": "lockout_policy" })),
            })
        })?;
        Ok((attempt, busy))
    }

    /// Что мог засчитать роутер, засчитано и здесь: лишняя отметка стоит ожидания, недостающая — бана.
    fn end_exchange(&self, attempt: RouterAttempt, key: ClientKey, from: &str, policy: &Lockout, verdict: &RouterVerdict) {
        let mut r = self.router();
        match verdict {
            RouterVerdict::Ok | RouterVerdict::Unavailable(_) | RouterVerdict::Stopped => r.fails.released(attempt),
            RouterVerdict::Invalid | RouterVerdict::Unsure(_) => {
                let now = (self.boot)();
                r.fails.failed(attempt, now);
                router_closed(&mut r.fails, key, from, policy, now);
                // Под замком: записи идут в порядке отметок.
                if let Err(e) = self.auth.sessions.save(r.fails.stamps()) {
                    log::error(format_args!("вход: отказ роутера не записан: {e}; до перезапуска ядра он в памяти"));
                }
            }
        }
    }

    /// Остановка ядра. Сразу: новые обмены с роутером не начинаются, а не отправившие доказательства пароля
    /// прекращаются — отказа за ними нет. Возвращённое ждёт остальных — их исход записан; каждому осталось не
    /// больше двух запросов, то есть `2 × ROUTER_BOUND` от этого вызова. В конце пишет файл: обращения к
    /// сессиям его не трогали.
    pub fn settle(&self) -> impl Future<Output = ()> + Send + use<> {
        let x = self.clone();
        let busy = x.router().busy.take();
        if let Some(busy) = &busy {
            busy.send_replace(());
        }
        async move {
            if let Some(busy) = busy {
                busy.closed().await;
            }
            let r = x.router();
            if let Err(e) = x.auth.sessions.save(r.fails.stamps()) {
                log::error(format_args!("остановка: сессии и отказы роутера не записаны: {e}"));
            }
        }
    }

    fn router(&self) -> MutexGuard<'_, Router> {
        self.router.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn logout(&self, presented: &[&str]) {
        presented.iter().for_each(|t| self.auth.sessions.end(t));
    }

    /// Сессию не продлевает: фоновый опрос держал бы её вечно.
    pub fn status(&self, presented: &[&str]) -> Status {
        let who = presented.iter().find_map(|t| self.auth.sessions.peek(t));
        let mut methods = vec![Method::Router];
        if shadow::available(&self.files) {
            methods.push(Method::Entware);
        }
        Status { authenticated: who.is_some(), who, methods }
    }

    /// `None` — ни одной живой сессии.
    pub fn ticket(&self, presented: &[&str]) -> Option<String> {
        presented.iter().find_map(|t| self.auth.sessions.ticket(t))
    }

    /// Новый ключ; прежний и потоки вошедших по нему кончаются. Хранится только хэш.
    pub async fn issue_key(&self) -> Result<String, ApiError> {
        let key = format!("awgk_{}", self.auth.sessions.random());
        let hash = key_hash(&key).to_string();
        self.write(|a| a.api_key_hash = Some(hash), |auth| auth.sessions.rotate_key()).await?;
        Ok(key)
    }

    pub async fn revoke_key(&self) -> Result<(), ApiError> {
        self.write(|a| a.api_key_hash = None, |auth| auth.sessions.rotate_key()).await
    }

    pub async fn set_ttl(&self, e: AuthEdit) -> Result<AuthView, ApiError> {
        // Срок — из хранилища, а не свой: из двух правок разом последней применится записанная последней.
        let apply = |auth: &Auth| auth.sessions.set_ttl(hours(auth.store.get().settings.auth.session_ttl_hours));
        self.write(move |a| a.session_ttl_hours = e.session_ttl_hours, apply).await?;
        Ok(self.settings())
    }

    pub fn settings(&self) -> AuthView {
        let a = &self.auth.store.get().settings.auth;
        AuthView { session_ttl_hours: a.session_ttl_hours, api_key: a.api_key_hash.is_some() }
    }

    /// Записать раздел, затем применить: незаписанное не действует. Записанное применяется и без клиента.
    /// Не изменилось — ни записи, ни события.
    async fn write(&self, set: impl FnOnce(&mut AuthSettings) + Send + 'static, apply: fn(&Auth)) -> Result<(), ApiError> {
        let (auth, bus) = (self.auth.clone(), self.bus.clone());
        detached(async move {
            let r = auth.store.update(|c| {
                set(&mut c.settings.auth);
                Ok::<(), Infallible>(())
            });
            match r.await {
                Ok(Changed::Unchanged) => return Ok(()),
                Ok(Changed::Written) => {}
                Err(e @ UpdateError::Closed) => return Err(ApiError::new(Code::Unavailable, e.to_string())),
                Err(e) => {
                    log::error(format_args!("настройки входа не записаны: {e}"));
                    return Err(ApiError::new(Code::Internal, e.to_string()));
                }
            }
            apply(&auth);
            bus.publish(Event::Invalidated { resource: Resource::Settings.into(), reason: "changed".to_owned() });
            Ok(())
        })
        .await
    }
}

/// Доля предела закрылась — одна строка, пока она не откроется; отказы по ней молчат. Закрытую ещё до старта
/// ядра назовёт первый отказ.
fn router_closed(fails: &mut RouterFails, key: ClientKey, from: &str, policy: &Lockout, now: u64) {
    let whose = if key == ClientKey::Proxy { "прокси роутера" } else { "локальной сети" };
    match fails.closed(key, policy, now) {
        Some(RouterDenied::Wait(d)) => log::warn(format_args!("{from}: способ router для {whose} закрыт на {} с: предел отказов исчерпан", d.as_secs())),
        Some(RouterDenied::NoBudget) => log::error(format_args!("{from}: пароль не проверен: политика блокировки роутера не оставляет попыток для {whose}")),
        None => {}
    }
}

/// Остановка ядра — не отказ проверки: строки в журнале нет, ответ один — начат обмен или нет.
fn stopping() -> Refusal {
    Refusal::Unchecked(ApiError::new(Code::Unavailable, "ядро останавливается"))
}

/// Один ответ на все отказы: по нему не узнать, есть ли такой логин.
fn wrong() -> Refusal {
    Refusal::Counted(ApiError::new(Code::AuthFailed, "неверный логин или пароль"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use awgm_devkit::auth::{AuthSeed, FakeAuth, FakeMode, Scheme, random_bytes};
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{HeaderMap, Request};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use std::cell::OnceCell;
    use std::os::unix::fs::MetadataExt;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::sync::{mpsc, oneshot};
    use tokio::time::{advance, timeout};
    use tower::ServiceExt;

    use crate::http::{App, router as api};
    use crate::module::exclusive::Exclusive;
    use crate::module::install::Installer;
    use crate::module::{Modules, Registry, disk};
    use crate::ndms::hooks::{HOOKS_CAP, Hook, HookKind};
    use crate::testutil::{FakeNdms, Reply, TmpDir, guarded, read_req, resp};
    use crate::tunnel::supervisor;
    use crate::tunnel::world::{World, test_world};

    const HTTP: &str = "/rci/show/rc/ip/http";
    const LOGIN: &str = "admin";
    const PASSWORD: &str = "correct horse";
    /// Пароль `Hello world!` — вектор спецификации SHA-crypt.
    const SHADOW: &str = "root:$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1:1::::::\n\
        locked:!$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1:1::::::\n";
    const LAN: &str = "192.168.1.5";
    const LAN2: &str = "192.168.1.6";
    /// Через прокси роутера: пришёл с его же адреса.
    const PROXY: &str = "192.168.1.1";

    thread_local! {
        static START: OnceCell<Instant> = const { OnceCell::new() };
    }

    /// Часы файла идут вместе с часами tokio.
    fn boot() -> u64 {
        1_000_000 + START.with(|s| s.get_or_init(Instant::now).elapsed().as_secs())
    }

    struct Hx {
        f: FakeNdms,
        a: FakeAuth,
        d: TmpDir,
        w: World,
        x: Access,
        app: axum::Router,
        app_of: Box<dyn Fn(Access) -> axum::Router>,
        _hooks: mpsc::Sender<Hook>,
    }

    #[derive(Debug)]
    struct Answer {
        status: u16,
        headers: HeaderMap,
        text: String,
    }

    impl Answer {
        fn json(&self) -> Value {
            serde_json::from_str(&self.text).unwrap_or_else(|e| panic!("{e}: {self:?}"))
        }

        /// Статус и код ошибки.
        fn brief(&self) -> (u16, String) {
            let code = serde_json::from_str::<Value>(&self.text).ok().and_then(|v| Some(v["code"].as_str()?.to_owned()));
            (self.status, code.unwrap_or_default())
        }

        fn set_cookie(&self) -> &str {
            self.headers["set-cookie"].to_str().unwrap()
        }

        /// `Cookie` следующих запросов.
        fn cookie(&self) -> String {
            self.set_cookie().split(';').next().unwrap().to_owned()
        }
    }

    fn no(status: u16, code: &str) -> (u16, String) {
        (status, code.to_owned())
    }

    fn policy(port: u16, threshold: Option<u32>) -> &'static str {
        let p = match threshold {
            Some(t) => json!({"enable": true, "threshold": t, "duration": 15, "observation-window": 3}),
            None => json!({"enable": false}),
        };
        json!({"port": port, "lockout-policy": p}).to_string().leak()
    }

    async fn hx() -> Hx {
        let (f, d) = (FakeNdms::start(awgm_devkit::KN1810).await, TmpDir::new("access"));
        let seed = AuthSeed { challenge: || "CHALLENGE0123".to_owned(), salt: *b"fedcba9876543210", nonce: random_bytes };
        let a = FakeAuth::start(LOGIN, PASSWORD, Scheme::Ndw4 { iter: 1, memcost_kib: 8 }, seed).await;
        f.set_iface("Bridge0", json!({"address": "127.0.0.1"}));
        f.get_rule(HTTP, Reply::Raw(policy(a.addr().port(), Some(5))));
        std::fs::write(d.join("shadow"), SHADOW).unwrap();
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let x = open(&w, &d);
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let tunnels = supervisor::spawn(w.clone(), rx, Box::new(std::fs::File::open("/dev/urandom").unwrap()), || 1);
        let exclusive = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), Registry::of(Vec::new()));
        let ports = crate::testutil::ports(&w, Modules::fixed(Vec::new()));
        let publications = crate::testutil::publications(&w, Modules::fixed(Vec::new()));
        let bus = w.bus.clone();
        let app_of = Box::new(move |x: Access| {
            let modules = Modules::fixed(Vec::new());
            let app = App { system: Default::default(), stats: crate::sys::stats::Stats::idle(), tunnels: tunnels.clone(), modules: modules.clone(), exclusive: exclusive.clone(), ports: ports.clone(), publications: publications.clone(), bus: bus.clone(), installer: Installer::idle(disk::empty_catalog()), access: x.clone() };
            guarded(api(app), x.auth, modules)
        });
        crate::log::take_lines();
        Hx { app: app_of(x.clone()), app_of, f, a, d, w, x, _hooks: hooks }
    }

    fn open(w: &World, d: &TmpDir) -> Access {
        let files = ShadowFiles { shadow: d.join("shadow"), passwd: d.join("passwd") };
        Access::open(d.join("run/auth.json"), files, w.ndms.clone(), w.store.clone(), w.bus.clone(), boot)
    }

    fn body(login: &str, password: &str, method: &str) -> String {
        json!({"login": login, "password": password, "method": method}).to_string()
    }

    impl Hx {
        /// Порог роутера и порт его `/auth`.
        fn router_at(&self, port: u16, threshold: Option<u32>) {
            self.f.clear_rules();
            self.f.get_rule(HTTP, Reply::Raw(policy(port, threshold)));
        }

        fn threshold(&self, t: Option<u32>) {
            self.router_at(self.a.addr().port(), t);
        }

        /// Ядро запущено заново с теми же файлами.
        fn restart(&mut self) {
            self.x = open(&self.w, &self.d);
            self.app = (self.app_of)(self.x.clone());
        }

        /// Запрос со страницы панели.
        async fn send(&self, from: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Answer {
            let r = self.stream(from, method, path, headers, body).await;
            let (status, headers) = (r.status().as_u16(), r.headers().clone());
            let b = r.into_body().collect().await.unwrap().to_bytes();
            Answer { status, headers, text: String::from_utf8(b.to_vec()).unwrap() }
        }

        /// То же; тело ответа ещё не прочитано.
        async fn stream(&self, from: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> axum::response::Response {
            let mut r = Request::builder().method(method).uri(path).header("host", "192.168.1.1:2222").header("origin", "http://192.168.1.1:2222");
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            let mut r = r.body(Body::from(body.to_owned())).unwrap();
            let peer = Peer { remote: format!("{from}:40000").parse().unwrap(), local: "192.168.1.1:2222".parse().unwrap() };
            r.extensions_mut().insert(ConnectInfo(peer));
            self.app.clone().oneshot(r).await.unwrap()
        }

        async fn login(&self, from: &str, password: &str) -> Answer {
            self.send(from, "POST", "/api/auth/login", &[], &body(LOGIN, password, "router")).await
        }

        async fn entware(&self, from: &str, login: &str, password: &str) -> Answer {
            self.send(from, "POST", "/api/auth/login", &[], &body(login, password, "entware")).await
        }

        /// Запрос с этой cookie; тело — для меняющих.
        async fn with(&self, cookie: &str, method: &str, path: &str, body: &str) -> Answer {
            self.send(LAN, method, path, &[("cookie", cookie)], body).await
        }

        async fn by_key(&self, key: &str, method: &str, path: &str) -> Answer {
            self.send(LAN, method, path, &[("authorization", &format!("Bearer {key}"))], "").await
        }

        /// Вошедший паролем Entware: роутер в счёте не участвует.
        async fn cookie(&self) -> String {
            let r = self.entware(LAN, "root", "Hello world!").await;
            assert_eq!(r.status, 200, "{r:?}");
            r.cookie()
        }

        /// Отметки отказов роутера: в файле и в памяти одни.
        fn stamps(&self) -> Vec<(u64, bool)> {
            let mem: Vec<_> = self.x.router().fails.stamps().iter().map(|s| (s.at, s.proxy)).collect();
            let disk = std::fs::read(self.d.join("run/auth.json")).map(|b| serde_json::from_slice::<Value>(&b).unwrap()).unwrap_or_default();
            let disk: Vec<_> = disk["routerFailures"].as_array().into_iter().flatten().map(|s| (s["at"].as_u64().unwrap(), s["proxy"].as_bool().unwrap())).collect();
            assert_eq!(disk, mem);
            mem
        }

        /// Сколько отказов до блока осталось у клиента: попытки занимаются и бросаются.
        fn left(&self, from: &str) -> usize {
            let peer = Peer { remote: format!("{from}:1").parse().unwrap(), local: "192.168.1.1:1".parse().unwrap() };
            let mut c = self.x.auth.clients();
            let held: Vec<_> = std::iter::from_fn(|| c.begin(ClientKey::of(&peer), Instant::now()).ok()).collect();
            held.len()
        }

        fn core_json(&self) -> (Vec<u8>, i64, i64, u64) {
            let m = std::fs::metadata(self.d.join("core.json")).unwrap();
            (std::fs::read(self.d.join("core.json")).unwrap(), m.mtime(), m.mtime_nsec(), m.ino())
        }

        /// Запись `core.json` отказывает (и у root): на месте временного — непустой каталог.
        fn break_core_json(&self) {
            std::fs::create_dir_all(self.d.join("core.json.part/x")).unwrap();
        }
    }

    /// Роутер x-ndw2, который держит ответ на пароль: сообщает, что пароль получен, и ждёт, чем ответить.
    pub(crate) async fn slow_router() -> (u16, mpsc::UnboundedReceiver<oneshot::Sender<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, (tx, rx)) = (l.local_addr().unwrap().port(), mpsc::unbounded_channel());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let (head, _) = read_req(&mut s).await.unwrap();
                let answer = if head.starts_with("get") {
                    resp("401 Unauthorized", "X-NDM-Realm: r\r\nX-NDM-Challenge: c\r\n", "")
                } else {
                    let (reply, answer) = oneshot::channel();
                    tx.send(reply).unwrap();
                    answer.await.unwrap()
                };
                s.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        (port, rx)
    }

    pub(crate) fn refused() -> String {
        resp("401 Unauthorized", "", "")
    }

    /// Строки о закрытии с прошлого чтения журнала.
    fn closings() -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.contains("закрыт на")).collect()
    }

    fn event(rx: &mut mpsc::UnboundedReceiver<Arc<Event>>) -> Option<(String, String)> {
        match &*rx.try_recv().ok()? {
            Event::Invalidated { resource, reason } => Some((resource.as_str().to_owned(), reason.clone())),
            e => panic!("{e:?}"),
        }
    }

    /// Таймер tokio округляет до миллисекунды вверх.
    fn delayed(t: Instant) -> bool {
        (FAIL_DELAY..FAIL_DELAY + Duration::from_millis(10)).contains(&t.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn login_router_sets_cookie_and_status() {
        let x = hx().await;
        let r = x.login(LAN, PASSWORD).await;
        assert_eq!((r.status, r.json()), (200, json!({"login": LOGIN, "method": "router"})));
        let (token, rest) = r.set_cookie().strip_prefix("awgm_session=").unwrap().split_once("; ").unwrap();
        assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()), "{token}");
        assert_eq!(rest, "HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000");
        let s = x.with(&r.cookie(), "GET", "/api/auth/status", "").await;
        assert_eq!((s.status, s.json()), (200, json!({"authenticated": true, "who": {"login": LOGIN, "method": "router"}, "methods": ["router", "entware"]})));
        assert_eq!(x.with(&r.cookie(), "GET", "/api/tunnels", "").await.status, 200);
        assert_eq!(x.with("a=1", "GET", "/api/tunnels", "").await.brief(), no(401, "auth_required"));
        assert_eq!((x.a.rejections(), x.stamps(), x.left(LAN)), (0, vec![], 5));
    }

    #[tokio::test(start_paused = true)]
    async fn login_entware_ok() {
        let x = hx().await;
        let r = x.entware(LAN, "root", "Hello world!").await;
        assert_eq!((r.status, r.json()), (200, json!({"login": "root", "method": "entware"})));
        assert_eq!(x.with(&r.cookie(), "GET", "/api/tunnels", "").await.status, 200);
        assert_eq!((x.a.requests(), x.f.gets(HTTP)), (0, 0), "роутер ни при чём");
    }

    // Мутация: `method` по умолчанию — router → красный.
    #[tokio::test(start_paused = true)]
    async fn login_method_required() {
        let x = hx().await;
        let r = x.send(LAN, "POST", "/api/auth/login", &[], &json!({"login": LOGIN, "password": PASSWORD}).to_string()).await;
        assert_eq!(r.brief(), no(400, "invalid_body"));
        assert_eq!(x.a.requests(), 0);
    }

    // B4. Мутация: убрать задержку → красный.
    #[tokio::test(start_paused = true)]
    async fn login_wrong_password_401_after_delay() {
        let x = hx().await;
        for (n, entware) in [false, true].into_iter().enumerate() {
            let t = Instant::now();
            let r = if entware { x.entware(LAN, "root", "wrong").await } else { x.login(LAN, "wrong").await };
            assert_eq!(r.brief(), no(401, "auth_failed"));
            assert!(delayed(t), "{:?}", t.elapsed());
            assert!(!r.headers.contains_key("set-cookie"));
            assert_eq!(x.left(LAN), 4 - n);
        }
        // Отметка роутера — одна: пароль Entware он не видел.
        assert_eq!((x.a.rejections(), x.stamps()), (1, vec![(boot(), false)]));
    }

    // Мутация: свой текст любому из отказов → красный.
    #[tokio::test(start_paused = true)]
    async fn login_entware_rejections_collapse() {
        let x = hx().await;
        let mut seen = Vec::new();
        for (login, password) in [("root", "wrong"), ("nosuch", "Hello world!"), ("locked", "Hello world!")] {
            let t = Instant::now();
            let r = x.entware(LAN, login, password).await;
            assert!(delayed(t));
            seen.push((r.status, r.headers, r.text));
        }
        assert_eq!(seen[0].0, 401);
        assert!(seen.iter().all(|r| *r == seen[0]), "{seen:?}");
        assert_eq!(x.x.kdf.started(), 3);
    }

    // B3. Хэш — от `keenetic` (md5-crypt, `openssl passwd -1`).
    #[tokio::test(start_paused = true)]
    async fn login_weak_password_403_counts_failure() {
        let x = hx().await;
        std::fs::write(x.d.join("shadow"), "root:$1$KEEN$4l9jukOt7bnM8Y0ZqAcTP1:1::::::\n").unwrap();
        let t = Instant::now();
        assert_eq!(x.entware(LAN, "root", "keenetic").await.brief(), no(403, "weak_password"));
        assert!(delayed(t));
        assert_eq!((x.left(LAN), x.stamps()), (4, vec![]));
    }

    // B5. Мутации: порядок «роутер, потом ограничитель» → RCI спрошен; без заголовка → красный.
    #[tokio::test(start_paused = true)]
    async fn login_blocked_client_429_with_retry_after() {
        let x = hx().await;
        x.threshold(None);
        for _ in 0..5 {
            assert_eq!(x.login(LAN, "wrong").await.status, 401);
        }
        let closed = "W вход: способ router, клиент 192.168.1.5: отказов подряд — 5, клиент закрыт на 30 с";
        assert_eq!(closings(), [closed]);
        let (asked, rci, counted, t) = (x.a.requests(), x.f.requests().len(), x.x.kdf.started(), Instant::now());
        for r in [x.login(LAN, PASSWORD).await, x.entware(LAN, "root", "Hello world!").await] {
            assert_eq!((r.brief(), &r.json()["details"]), (no(429, "too_many_attempts"), &json!({"retryAfter": 30})));
            assert_eq!(r.headers["retry-after"], "30");
        }
        assert_eq!((x.a.requests(), x.f.requests().len(), x.x.kdf.started()), (asked, rci, counted));
        assert_eq!(t.elapsed(), Duration::ZERO);
        // Допуск отвечает тем же: неверный ключ того же клиента.
        let r = x.by_key("no", "GET", "/api/tunnels").await;
        assert_eq!((r.status, r.headers["retry-after"].to_str().unwrap()), (429, "30"));
        assert_eq!(crate::log::take_lines(), [""; 0], "429 журнал не растят");
        assert_eq!(x.login(LAN2, PASSWORD).await.status, 200);
        // Новый блок — новая строка.
        advance(Duration::from_secs(30)).await;
        assert_eq!(x.login(LAN, "wrong").await.status, 401);
        assert_eq!(closings(), [closed]);
    }

    // Сами неверные ключи журнал не растят, блок виден. Мутации: без строки; ключ в строке → красный.
    #[tokio::test(start_paused = true)]
    async fn wrong_keys_block_is_logged_once() {
        let x = hx().await;
        for status in [401, 401, 401, 401, 401, 429, 429] {
            assert_eq!(x.by_key("wrong-key", "GET", "/api/tunnels").await.status, status);
        }
        assert_eq!(crate::log::take_lines(), ["W ключ API: клиент 192.168.1.5: отказов подряд — 5, клиент закрыт на 30 с"]);
    }

    // Порог 3 — по одному отказу локальной сети и прокси. Мутация: порог 5 вместо прочитанного → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_limit_follows_router_policy() {
        let x = hx().await;
        x.threshold(Some(3));
        assert_eq!(x.login(LAN, "wrong").await.status, 401);
        assert_eq!(x.login(PROXY, "wrong").await.status, 401);
        let line = |ip: &str, whose: &str| format!("W вход: способ router, клиент {ip}: способ router для {whose} закрыт на 185 с: предел отказов исчерпан");
        assert_eq!(closings(), [line(LAN, "локальной сети"), line(PROXY, "прокси роутера")]);
        let asked = x.a.requests();
        for from in [LAN2, PROXY, LAN] {
            let r = x.login(from, PASSWORD).await;
            assert_eq!(r.brief(), no(429, "too_many_attempts"));
            let secs = r.json()["details"]["retryAfter"].as_u64().unwrap();
            assert!((180..=185).contains(&secs), "{secs}");
            assert_eq!(r.headers["retry-after"], secs.to_string());
        }
        assert_eq!(x.a.requests(), asked, "роутер не спрошен");
        assert_eq!(x.left(LAN2), 5, "чужой предел — не отказ клиента");
        assert_eq!(crate::log::take_lines(), [""; 0], "429 журнал не растят");
        // Открылась и закрылась снова — новая строка.
        advance(Duration::from_secs(186)).await;
        assert_eq!(x.login(LAN2, "wrong").await.status, 401);
        assert_eq!(closings(), [line(LAN2, "локальной сети")]);
        // Без кэша: новая политика — со следующей попытки.
        x.threshold(Some(10));
        assert_eq!(x.login(LAN2, PASSWORD).await.status, 200);
    }

    // Мутация: `save` не зван → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_limit_survives_restart() {
        let mut x = hx().await;
        for from in [LAN, LAN2] {
            assert_eq!(x.login(from, "wrong").await.status, 401);
        }
        assert_eq!(x.stamps().len(), 2);
        x.restart();
        let asked = x.a.requests();
        crate::log::take_lines();
        for _ in 0..3 {
            assert_eq!(x.login("192.168.1.7", PASSWORD).await.brief(), no(429, "too_many_attempts"));
        }
        assert_eq!(x.a.requests(), asked);
        let log = crate::log::take_lines();
        assert!(log.len() == 1 && log[0].starts_with("W вход: способ router, клиент 192.168.1.7: способ router для локальной сети закрыт на 18"), "{log:?}");
        // Окно роутера вышло — вход открыт.
        advance(Duration::from_secs(186)).await;
        assert_eq!(x.login("192.168.1.7", PASSWORD).await.status, 200);
    }

    // Место занято попыткой в полёте: 429 есть, а закрытой доли ещё нет. Мутация: считать их закрытием → строка до
    // отказа роутера, красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_limit_held_by_flight_is_not_logged() {
        let x = hx().await;
        let (port, mut asked) = slow_router().await;
        x.router_at(port, Some(3));
        let mut first = std::pin::pin!(x.login(LAN, "wrong"));
        let reply = tokio::select! {
            r = &mut first => panic!("{r:?}"),
            r = asked.recv() => r.unwrap(),
        };
        assert_eq!(x.login(LAN2, PASSWORD).await.status, 429);
        assert_eq!(closings(), [""; 0]);
        reply.send(refused()).unwrap();
        assert_eq!(first.await.status, 401);
        assert_eq!(closings().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn login_router_limit_does_not_block_entware() {
        let x = hx().await;
        for from in [LAN, LAN2] {
            assert_eq!(x.login(from, "wrong").await.status, 401);
        }
        assert_eq!(x.login("192.168.1.7", PASSWORD).await.status, 429);
        assert_eq!(x.entware("192.168.1.7", "root", "Hello world!").await.status, 200);
    }

    // До пароля дело не дошло: счётчики нулевые, причина — в журнале. Мутация: отказ считать → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_unavailable_503_not_counted() {
        let x = hx().await;
        let refused = async |why: &str| {
            crate::log::take_lines();
            let r = x.login(LAN, PASSWORD).await;
            assert_eq!(r.brief(), no(503, "router_unavailable"), "{why}");
            assert!(r.json().get("details").is_none(), "{why}: {r:?}");
            assert!(!r.text.contains(why), "{r:?}");
            let log = crate::log::take_lines();
            assert!(log.iter().any(|l| l.starts_with("E вход: способ router, клиент 192.168.1.5: пароль не проверен: ") && l.contains(why)), "{log:?}");
            assert_eq!((x.stamps(), x.left(LAN)), (vec![], 5), "{why}");
        };
        x.a.set_mode(FakeMode::Stall);
        refused("не ответил в срок").await;
        x.a.set_mode(FakeMode::Open200);
        refused("роутер без пароля").await;
        x.a.set_mode(FakeMode::Normal);
        let asked = x.a.requests();
        x.f.clear_rules();
        x.f.get_rule(HTTP, Reply::Transport);
        refused(HTTP).await;
        assert_eq!(x.a.requests(), asked);
    }

    // Моста в карте нет — его ищет список, адреса нет и там — 503, но не навсегда: адрес приносит хук. Мутации: адрес
    // только из списка; без списка, когда в карте адреса нет → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_address_comes_with_the_hook() {
        let x = hx().await;
        let hook = |kind, address: &str| Hook { kind, id: "Bridge0".into(), system_name: "br0".into(), layer: String::new(), level: String::new(), address: address.into() };
        x.w.ndms.ifaces().apply(hook(HookKind::IfDestroyed, ""));
        assert_eq!(x.login(LAN, PASSWORD).await.status, 200, "мост — в списке");
        crate::log::take_lines();
        x.f.set_iface("Bridge0", json!({"address": ""}));
        x.w.ndms.ifaces().apply(hook(HookKind::IfDestroyed, ""));
        let asked = x.a.requests();
        assert_eq!(x.login(LAN, PASSWORD).await.brief(), no(503, "router_unavailable"));
        assert_eq!(crate::log::take_lines(), ["E вход: способ router, клиент 192.168.1.5: пароль не проверен: у Bridge0 нет адреса"]);
        assert_eq!((x.a.requests(), x.left(LAN)), (asked, 5));
        x.w.ndms.ifaces().apply(hook(HookKind::IfIpChanged, "127.0.0.1"));
        assert_eq!(x.login(LAN, PASSWORD).await.status, 200);
    }

    // Адрес из карты уже не роутера — новый берётся из списка один раз; чужой и там — не спрашиваем никого. Мутации:
    // без сверки; сверять только адрес из карты → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_asks_only_an_own_address() {
        let x = hx().await;
        let moved = || {
            let (id, system_name, address) = ("Bridge0".into(), "br0".into(), "192.0.2.1".into());
            x.w.ndms.ifaces().apply(Hook { kind: HookKind::IfIpChanged, id, system_name, layer: String::new(), level: String::new(), address });
        };
        let lists = || x.f.gets("/rci/show/interface");
        moved();
        for _ in 0..2 {
            assert_eq!(x.login(LAN, PASSWORD).await.status, 200);
            assert_eq!(lists(), 1);
        }
        moved();
        x.f.set_iface("Bridge0", json!({"address": "192.0.2.1"}));
        crate::log::take_lines();
        let (asked, t) = (x.a.requests(), Instant::now());
        assert_eq!(x.login(LAN, PASSWORD).await.brief(), no(503, "router_unavailable"));
        let log = crate::log::take_lines();
        assert!(log.len() == 1 && log[0].contains("адрес Bridge0: 192.0.2.1 не на этом роутере"), "{log:?}");
        // К чужому узлу не ходили: соединение с ним заняло бы срок запроса.
        assert_eq!((x.a.requests(), t.elapsed(), x.stamps(), x.left(LAN)), (asked, Duration::ZERO, vec![], 5));
    }

    // Отказ «доля закрыта» клиенту не считается, поэтому и роутеру дорогим не бывает: одно чтение `ip http` и ни одного
    // списка. Мутация: адрес — свежим списком → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_closed_share_reads_no_interface_list() {
        let x = hx().await;
        for from in [LAN, LAN2] {
            assert_eq!(x.login(from, "wrong").await.status, 401);
        }
        x.f.clear();
        let asked = x.a.requests();
        for _ in 0..50 {
            assert_eq!(x.login("192.168.1.7", PASSWORD).await.status, 429);
        }
        let read: Vec<_> = x.f.requests().into_iter().map(|r| r.path).collect();
        assert_eq!(read, [HTTP; 50]);
        assert_eq!(x.a.requests(), asked);
    }

    // Непроверенный пароль клиенту не считается, и строка на попытку растила бы журнал без предела. Мутации: строка на
    // каждую; причина не сверяется; проверка — и отказом — не забывает прежнюю; память одна на оба способа → красный.
    #[tokio::test(start_paused = true)]
    async fn login_not_checked_is_logged_once_per_reason() {
        let x = hx().await;
        let lines = || -> Vec<String> { crate::log::take_lines().into_iter().filter(|l| l.starts_with("E ")).collect() };
        let line = |method: &str, why: &str| format!("E вход: способ {method}, клиент 192.168.1.5: пароль не проверен: {why}");
        let (open, slow) = (line("router", "роутер без пароля"), line("router", "/auth роутера не ответил в срок"));
        let shadow = line("entware", "базы учёток Entware не читаются");
        let router = async |mode: FakeMode, password: &str, status: u16| {
            x.a.set_mode(mode);
            assert_eq!(x.login(LAN, password).await.status, status);
        };
        let entware = async |status: u16| assert_eq!(x.entware(LAN, "root", "Hello world!").await.status, status);
        std::fs::remove_file(x.d.join("shadow")).unwrap();
        for _ in 0..5 {
            router(FakeMode::Open200, PASSWORD, 503).await;
            entware(503).await;
        }
        assert_eq!(lines(), [open.clone(), shadow.clone()]);
        router(FakeMode::Stall, PASSWORD, 503).await;
        router(FakeMode::Open200, PASSWORD, 503).await;
        assert_eq!(lines(), [slow, open.clone()], "причина сменилась");
        for (password, status) in [(PASSWORD, 200), ("wrong", 401)] {
            router(FakeMode::Normal, password, status).await;
            router(FakeMode::Open200, PASSWORD, 503).await;
            assert_eq!(lines(), std::slice::from_ref(&open), "пароль проверялся: {status}");
        }
        entware(503).await;
        assert_eq!(lines(), [""; 0], "способы — порознь");
        std::fs::write(x.d.join("shadow"), SHADOW).unwrap();
        entware(200).await;
        std::fs::remove_file(x.d.join("shadow")).unwrap();
        entware(503).await;
        assert_eq!(lines(), [shadow]);
    }

    // Скрипт на роутере с отозванным ключом. Мутации: считать и loopback; не считать всё, что с роутера → красный.
    #[tokio::test(start_paused = true)]
    async fn revoked_key_on_the_router_does_not_close_the_proxy() {
        let x = hx().await;
        let key = x.x.issue_key().await.unwrap();
        x.x.revoke_key().await.unwrap();
        let bearer = format!("Bearer {key}");
        for (from, status) in [("127.0.0.1", 200), (PROXY, 429)] {
            for _ in 0..5 {
                assert_eq!(x.send(from, "GET", "/api/tunnels", &[("authorization", &bearer)], "").await.status, 401);
            }
            assert_eq!(x.login(PROXY, PASSWORD).await.status, status, "{from}");
        }
    }

    // Пароль у роутера был, ответа о нём нет: клиенту — 503 и ни отказа, роутеру — отметка. Мутация: `Unsure`
    // как `Unavailable` → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_lost_after_proof_marks_only_the_router() {
        let x = hx().await;
        x.threshold(Some(3));
        x.a.set_mode(FakeMode::NoDataPhase2);
        let t = Instant::now();
        assert_eq!(x.login(PROXY, PASSWORD).await.brief(), no(503, "router_unavailable"));
        assert_eq!(t.elapsed(), Duration::ZERO, "задержка — только засчитанному отказу");
        assert_eq!((x.stamps(), x.left(PROXY)), (vec![(boot(), true)], 5));
        assert_eq!(closings().len(), 1, "и такая отметка закрывает долю");
    }

    // Клиент ушёл, пока роутер думал: отказ роутера всё равно записан — временем ответа, а не начала, — и
    // клиенту засчитан. Мутации: проверка внутри запроса, а не своей задачей; `now` до обмена → красный.
    #[tokio::test(start_paused = true)]
    async fn login_dropped_client_still_records_failure() {
        let x = hx().await;
        let (port, mut asked) = slow_router().await;
        x.router_at(port, Some(5));
        let started = boot();
        let reply = tokio::select! {
            r = x.login(LAN, "wrong") => panic!("{r:?}"),
            r = asked.recv() => r.unwrap(),
        };
        advance(Duration::from_secs(7)).await;
        assert_eq!(x.left(LAN), 4, "попытка ещё в полёте");
        reply.send(refused()).unwrap();
        x.x.settle().await;
        assert_eq!(x.stamps(), [(started + 7, false)]);
        tokio::time::sleep(FAIL_DELAY).await;
        assert_eq!(x.left(LAN), 4);
    }

    // Мутации: `settle` не ждёт; новые обмены не закрыты → красный.
    #[tokio::test(start_paused = true)]
    async fn stop_waits_for_started_exchange_and_starts_no_new() {
        let x = hx().await;
        let (port, mut asked) = slow_router().await;
        x.router_at(port, Some(5));
        let reply = tokio::select! {
            r = x.login(LAN, "wrong") => panic!("{r:?}"),
            r = asked.recv() => r.unwrap(),
        };
        let mut stop = std::pin::pin!(x.x.settle());
        // Закрыто самим вызовом, а не ожиданием.
        assert_eq!(x.login(LAN2, PASSWORD).await.brief(), no(503, "unavailable"));
        assert!(timeout(Duration::from_secs(1), &mut stop).await.is_err());
        assert!(asked.try_recv().is_err());
        reply.send(refused()).unwrap();
        stop.await;
        assert_eq!(x.stamps().len(), 1);
        // Начатых нет — ждать нечего.
        x.x.settle().await;
    }

    // Обращения продлевают сессию только в памяти: срок после перезапуска идёт от последнего, а не от входа.
    // Мутация: `settle` не пишет файл → 401, красный.
    #[tokio::test(start_paused = true)]
    async fn stop_saves_last_use_of_sessions() {
        let mut x = hx().await;
        let c = x.cookie().await;
        advance(Duration::from_secs(20 * 3600)).await;
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
        x.x.settle().await;
        x.restart();
        advance(Duration::from_secs(10 * 3600)).await;
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
    }

    // Обмен стоит в очереди счёта, доказательства у роутера нет: остановка его прекращает, а не ждёт очереди.
    // Мутация: не прекращать → остановка висит, красный.
    #[tokio::test(start_paused = true)]
    async fn stop_drops_exchange_before_proof() {
        let x = hx().await;
        let _turn = x.x.kdf.hold().await;
        let mut login = std::pin::pin!(x.login(LAN, PASSWORD));
        assert!(timeout(Duration::from_secs(1), &mut login).await.is_err());
        assert_eq!(x.a.requests(), 2, "ждёт счёта");
        let t = Instant::now();
        let (r, ()) = timeout(Duration::from_secs(60), async { tokio::join!(login, x.x.settle()) }).await.expect("остановка ждёт очереди счёта");
        assert_eq!((r.brief(), t.elapsed()), (no(503, "unavailable"), Duration::ZERO));
        assert_eq!((x.stamps(), x.left(LAN)), (vec![], 5));
        // Ответ — тот же, что у входа после остановки; отказа в журнале нет.
        assert_eq!(r.text, x.login(LAN, PASSWORD).await.text);
        assert_eq!(crate::log::take_lines(), [] as [&str; 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn login_entware_unavailable_503() {
        let x = hx().await;
        std::fs::remove_file(x.d.join("shadow")).unwrap();
        let t = Instant::now();
        assert_eq!(x.entware(LAN, "root", "Hello world!").await.brief(), no(503, "entware_unavailable"));
        assert_eq!((t.elapsed(), x.left(LAN)), (Duration::ZERO, 5));
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("E вход: способ entware, клиент 192.168.1.5: ")));
    }

    // Мутация: запись `core.json` на входе → красный.
    #[tokio::test(start_paused = true)]
    async fn login_writes_no_flash() {
        let x = hx().await;
        let c = x.cookie().await;
        assert_eq!(x.with(&c, "PUT", "/api/settings/auth", r#"{"sessionTtlHours":5}"#).await.status, 200);
        let was = x.core_json();
        let c = x.login(LAN, PASSWORD).await.cookie();
        for _ in 0..50 {
            assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
        }
        assert_eq!(x.login(LAN, "wrong").await.status, 401);
        assert_eq!(x.with(&c, "POST", "/api/auth/logout", "").await.status, 204);
        assert_eq!(x.core_json(), was);
    }

    // Мутация: логин в строке журнала → красный.
    #[tokio::test(start_paused = true)]
    async fn login_log_has_no_secrets() {
        let x = hx().await;
        let token = x.login(LAN, PASSWORD).await.cookie();
        assert_eq!(x.login(PROXY, "wrong-secret").await.status, 401);
        x.entware(LAN, "root", "wrong-secret").await;
        let log = crate::log::take_lines();
        assert_eq!(log, [
            "I вход: способ router, клиент 192.168.1.5: пароль принят",
            "W вход: способ router, клиент 192.168.1.1: отказ: неверный логин или пароль",
            "W вход: способ entware, клиент 192.168.1.5: отказ: неверный логин или пароль",
        ]);
        let token = token.strip_prefix("awgm_session=").unwrap();
        for secret in [LOGIN, PASSWORD, "root", "wrong-secret", token] {
            assert!(!log.concat().contains(secret), "{secret}");
        }
    }

    // Мутация: предел экстрактора как есть → 413, красный.
    #[tokio::test(start_paused = true)]
    async fn login_oversize_body_400() {
        let x = hx().await;
        let good = body(LOGIN, PASSWORD, "router");
        let pad = |n: usize| format!("{}{good}", " ".repeat(n - good.len()));
        assert_eq!(x.send(LAN, "POST", "/api/auth/login", &[], &pad(4097)).await.brief(), no(400, "invalid_body"));
        assert_eq!(x.send(LAN, "POST", "/api/auth/login", &[], &pad(4096)).await.status, 200);
    }

    // Мутации: предел длиннее; пустые принимаются → счёт начат, красный.
    #[tokio::test(start_paused = true)]
    async fn login_long_password_400() {
        let x = hx().await;
        let (long, edge) = ("п".repeat(129), "п".repeat(128));
        for (login, password) in [("root", long.as_str()), ("root", ""), ("", "x"), (&"л".repeat(33), "x")] {
            for method in ["entware", "router"] {
                let r = x.send(LAN, "POST", "/api/auth/login", &[], &body(login, password, method)).await;
                assert_eq!(r.brief(), no(400, "invalid_body"), "{} {}", login.len(), password.len());
                assert!(password.is_empty() || !r.text.contains(&format!("\"{password}")), "{r:?}");
            }
        }
        assert_eq!((x.x.kdf.started(), x.a.requests(), x.left(LAN)), (0, 0, 5));
        assert_eq!(x.entware(LAN, &"л".repeat(32), &edge).await.status, 401);
        assert_eq!(x.x.kdf.started(), 1);
    }

    // Go: `TestAuthLogin_MalformedBodyNotCounted`. Мутация: разбор после `begin` с отказом в счёт → красный.
    #[tokio::test(start_paused = true)]
    async fn login_malformed_body_not_counted() {
        let x = hx().await;
        let bad = [
            "", "{", "[]", "null", r#""s3cret""#, r#"{"login":"admin","password":"s3cret"}"#, r#"{"login":"admin","password":["s3cret"],"method":"router"}"#,
            r#"{"login":"admin","password":"s3cret","method":"s3cret"}"#, r#"{"login":"admin","password":"s3cret","method":"router","s3cret":1}"#, r#"{"login":"s3cret","method":"router"}"#,
        ];
        for b in bad {
            let r = x.send(LAN, "POST", "/api/auth/login", &[], b).await;
            assert_eq!(r.brief(), no(400, "invalid_body"), "{b}");
            assert!(!r.text.contains("s3cret"), "{r:?}");
        }
        assert_eq!(x.login(LAN, PASSWORD).await.status, 200);
    }

    // Мутации: `NoBudget` как `Wait` → 429; без `reason` → красный.
    #[tokio::test(start_paused = true)]
    async fn login_router_no_budget_503() {
        let x = hx().await;
        x.threshold(Some(1));
        let r = x.login(LAN, PASSWORD).await;
        assert_eq!((r.brief(), &r.json()["message"]), (no(503, "router_unavailable"), &json!("политика блокировки роутера не оставляет попыток")));
        assert_eq!(r.json()["details"], json!({"reason": "lockout_policy"}));
        assert_eq!(x.login(LAN2, PASSWORD).await.status, 503);
        assert_eq!((x.a.requests(), x.left(LAN)), (0, 5));
        assert_eq!(crate::log::take_lines(), ["E вход: способ router, клиент 192.168.1.5: пароль не проверен: политика блокировки роутера не оставляет попыток для локальной сети"]);
    }

    // Мутация: `create` без прежнего токена → красный.
    #[tokio::test(start_paused = true)]
    async fn login_with_live_cookie_replaces_session() {
        let x = hx().await;
        let (old, other) = (x.cookie().await, x.cookie().await);
        let again = async |password: &str| x.send(LAN, "POST", "/api/auth/login", &[("cookie", &old)], &body(LOGIN, password, "router")).await;
        assert_eq!(again("wrong").await.status, 401);
        assert_eq!(x.with(&old, "GET", "/api/tunnels", "").await.status, 200, "отказ прежнюю не кончает");
        let new = again(PASSWORD).await.cookie();
        assert_eq!(x.with(&old, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
        for c in [&new, &other] {
            assert_eq!(x.with(c, "GET", "/api/tunnels", "").await.status, 200);
        }
    }

    // Мутация: билет вошедшему по ключу → красный.
    #[tokio::test(start_paused = true)]
    async fn ticket_endpoint_guarded_and_bound() {
        let x = hx().await;
        assert_eq!(x.with("a=1", "POST", "/api/auth/ticket", "").await.brief(), no(401, "auth_required"));
        let c = x.cookie().await;
        let r = x.with(&c, "POST", "/api/auth/ticket", "").await;
        let v = r.json();
        let t = v["ticket"].as_str().unwrap();
        assert_eq!((r.status, t.len(), v.as_object().unwrap().len()), (200, 64, 1));
        // Билет — этой сессии: допускает рукопожатие и кончается вместе с ней.
        let ws = async |t: &str| x.send(LAN, "GET", &format!("/api/m/nope/ws?ticket={t}"), &[("upgrade", "websocket"), ("connection", "Upgrade")], "").await.brief();
        assert_eq!(ws(t).await, no(404, "not_found"));
        assert_eq!(ws(t).await, no(401, "auth_required"));
        let t = x.with(&c, "POST", "/api/auth/ticket", "").await.json()["ticket"].as_str().unwrap().to_owned();
        let key = x.with(&c, "POST", "/api/auth/key", "").await.json()["key"].as_str().unwrap().to_owned();
        assert_eq!(x.by_key(&key, "POST", "/api/auth/ticket").await.brief(), no(400, "invalid_body"));
        let both = [("cookie", c.as_str()), ("authorization", &format!("Bearer {key}"))];
        assert_eq!(x.send(LAN, "POST", "/api/auth/ticket", &both, "").await.brief(), no(400, "invalid_body"));
        x.with(&c, "POST", "/api/auth/logout", "").await;
        assert_eq!(ws(&t).await, no(401, "auth_required"));
    }

    // Мутация: выход только стирает cookie → красный.
    #[tokio::test(start_paused = true)]
    async fn logout_ends_session_and_clears_cookie() {
        let x = hx().await;
        let (c, other) = (x.cookie().await, x.cookie().await);
        let r = x.with(&c, "POST", "/api/auth/logout", "").await;
        assert_eq!((r.status, r.set_cookie()), (204, "awgm_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"));
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
        assert_eq!(x.with(&other, "GET", "/api/tunnels", "").await.status, 200);
        assert_eq!(x.with("a=1", "POST", "/api/auth/logout", "").await.status, 204);
    }

    // Cookie с нашим именем может поставить и соседний сервис. Мутации: смотреть только первую; выход кончает
    // одну; вход заменяет первую предъявленную, а не живую; вход заменяет все → красный.
    #[tokio::test(start_paused = true)]
    async fn login_status_and_logout_look_at_every_cookie() {
        let x = hx().await;
        let (a, b) = (x.cookie().await, x.cookie().await);
        let alive = async |c: &str| x.with(c, "GET", "/api/auth/status", "").await.json()["authenticated"] == true;
        let all = format!("awgm_session=bad; {a}; {b}");
        assert!(alive(&all).await);
        assert_eq!(x.with(&all, "POST", "/api/auth/ticket", "").await.status, 200);
        let new = x.send(LAN, "POST", "/api/auth/login", &[("cookie", &all)], &body(LOGIN, PASSWORD, "router")).await.cookie();
        assert_eq!((alive(&a).await, alive(&b).await, alive(&new).await), (false, true, true));
        assert_eq!(x.with(&format!("awgm_session=bad; {b}; {new}"), "POST", "/api/auth/logout", "").await.status, 204);
        assert_eq!((alive(&b).await, alive(&new).await), (false, false));
    }

    // Мутация: `lookup` вместо `peek` → красный.
    #[tokio::test(start_paused = true)]
    async fn status_does_not_slide() {
        let x = hx().await;
        let c = x.cookie().await;
        let status = async || x.with(&c, "GET", "/api/auth/status", "").await.json()["authenticated"].clone();
        advance(hours(23)).await;
        assert_eq!(status().await, true);
        advance(hours(1)).await;
        assert_eq!(status().await, false);
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
    }

    // Мутация: способы — постоянный список → красный.
    #[tokio::test(start_paused = true)]
    async fn status_methods_reflect_entware_files() {
        let x = hx().await;
        let status = async || x.with("a=1", "GET", "/api/auth/status", "").await.json();
        assert_eq!(status().await, json!({"authenticated": false, "methods": ["router", "entware"]}));
        std::fs::remove_file(x.d.join("shadow")).unwrap();
        assert_eq!(status().await["methods"], json!(["router"]));
        std::fs::write(x.d.join("passwd"), "root:x:0:0::/:/bin/sh\n").unwrap();
        assert_eq!(status().await["methods"], json!(["router", "entware"]));
    }

    // Мутации: ключ в файле вместо хэша; ответ настроек с хэшем; ответ с ключом без `no-store` → красный.
    #[tokio::test(start_paused = true)]
    async fn key_issue_shows_once_then_hash_only() {
        use sha2::Digest;
        let x = hx().await;
        let c = x.cookie().await;
        let issue = async || {
            let r = x.with(&c, "POST", "/api/auth/key", "").await;
            assert_eq!((r.status, r.headers["cache-control"].to_str().unwrap()), (201, "no-store"));
            r.json()["key"].as_str().unwrap().to_owned()
        };
        let key = issue().await;
        let hex = key.strip_prefix("awgk_").unwrap();
        assert!(hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()), "{key}");
        let file = String::from_utf8(x.core_json().0).unwrap();
        let hash: String = sha2::Sha256::digest(&key).iter().map(|b| format!("{b:02x}")).collect();
        let v: Value = serde_json::from_str(&file).unwrap();
        assert_eq!(v["settings"]["auth"]["apiKeyHash"], hash.as_str());
        assert!(!file.contains(hex));
        let s = x.with(&c, "GET", "/api/settings", "").await;
        assert_eq!((s.status, s.json()), (200, json!({"auth": {"sessionTtlHours": 24, "apiKey": true}})));
        assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.status, 200);
        let new = issue().await;
        assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.brief(), no(401, "auth_required"));
        assert_eq!(x.by_key(&new, "GET", "/api/tunnels").await.status, 200);
        let log = crate::log::take_lines().concat();
        assert!(!log.contains(hex) && !log.contains(&hash), "{log}");
    }

    // Мутация: отзыв без записи → красный.
    #[tokio::test(start_paused = true)]
    async fn key_revoke_closes_key() {
        let x = hx().await;
        let c = x.cookie().await;
        let key = x.with(&c, "POST", "/api/auth/key", "").await.json()["key"].as_str().unwrap().to_owned();
        let lease = x.x.auth.enter_by_key(&key).unwrap();
        assert!(timeout(FAIL_DELAY, lease.ended()).await.is_err());
        assert_eq!(x.with(&c, "DELETE", "/api/auth/key", "").await.status, 204);
        assert!(timeout(FAIL_DELAY, lease.ended()).await.is_ok(), "потоки вошедшего по ключу");
        assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.brief(), no(401, "auth_required"));
        assert_eq!(x.with(&c, "GET", "/api/settings", "").await.json()["auth"]["apiKey"], false);
        let was = x.core_json();
        assert_eq!(x.with(&c, "DELETE", "/api/auth/key", "").await.status, 204);
        assert_eq!(x.core_json(), was);
    }

    // Записать не вышло — прежний ключ и прежний срок действуют. Мутация: применить до записи → красный.
    #[tokio::test(start_paused = true)]
    async fn key_and_ttl_apply_only_after_write() {
        let x = hx().await;
        let c = x.cookie().await;
        let key = x.with(&c, "POST", "/api/auth/key", "").await.json()["key"].as_str().unwrap().to_owned();
        let lease = x.x.auth.enter_by_key(&key).unwrap();
        let mut events = x.w.bus.tap();
        x.break_core_json();
        crate::log::take_lines();
        for (m, p, b) in [("POST", "/api/auth/key", ""), ("DELETE", "/api/auth/key", ""), ("PUT", "/api/settings/auth", r#"{"sessionTtlHours":1}"#)] {
            assert_eq!(x.with(&c, m, p, b).await.brief(), no(500, "internal"), "{m} {p}");
        }
        let log = crate::log::take_lines();
        assert!(log.len() == 3 && log.iter().all(|l| l.starts_with("E настройки входа не записаны: ") && l.contains("core.json")), "{log:?}");
        assert!(timeout(FAIL_DELAY, lease.ended()).await.is_err());
        assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.status, 200);
        assert_eq!(event(&mut events), None);
        advance(hours(2)).await;
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
    }

    // Клиент ушёл посреди отзыва: записанное всё равно применено. Мутация: запись внутри запроса, а не своей
    // задачей → красный.
    #[tokio::test(start_paused = true)]
    async fn key_revoke_outlives_dropped_client() {
        let x = hx().await;
        let key = x.x.issue_key().await.unwrap();
        let lease = x.x.auth.enter_by_key(&key).unwrap();
        // Один опрос: правка в очереди хранилища, ответа ещё нет.
        assert!(futures_now(x.x.revoke_key()).await.is_none());
        timeout(Duration::from_secs(5), lease.ended()).await.expect("отзыв не применён");
        assert!(!x.x.auth.key_matches(&key));
    }

    /// Один опрос, затем работа брошена.
    async fn futures_now<T>(f: impl Future<Output = T>) -> Option<T> {
        let mut f = std::pin::pin!(f);
        std::future::poll_fn(|cx| {
            std::task::Poll::Ready(match f.as_mut().poll(cx) {
                std::task::Poll::Ready(v) => Some(v),
                std::task::Poll::Pending => None,
            })
        })
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn key_endpoints_guarded() {
        let x = hx().await;
        for (m, p) in [("POST", "/api/auth/key"), ("DELETE", "/api/auth/key"), ("GET", "/api/settings"), ("PUT", "/api/settings/auth")] {
            assert_eq!(x.with("a=1", m, p, r#"{"sessionTtlHours":2}"#).await.brief(), no(401, "auth_required"), "{m} {p}");
        }
        assert!(!x.d.join("core.json").exists());
    }

    // B12, B13. Мутации: снять `deny_unknown_fields`; снять проверку пределов; не звать `set_ttl` → красный.
    #[tokio::test(start_paused = true)]
    async fn settings_auth_put_validates_and_applies() {
        let x = hx().await;
        let c = x.cookie().await;
        for (b, path) in [
            (r#"{"sessionTtlHours":0}"#, "settings.auth.sessionTtlHours: 0 вне 1…720"),
            (r#"{"sessionTtlHours":721}"#, "settings.auth.sessionTtlHours: 721 вне 1…720"),
            (r#"{"sessionTtlHours":"24"}"#, "settings.auth.sessionTtlHours: "),
            (r#"{}"#, "sessionTtlHours"),
            (r#"{"sessionTtlHours":2,"bogus":1}"#, "`bogus`"),
            (r#"{"sessionTtlHours":2,"apiKeyHash":"cafebabe"}"#, "`apiKeyHash`"),
            (r#"{"sessionTtlHours":2,"apiKey":false}"#, "`apiKey`"),
        ] {
            let r = x.with(&c, "PUT", "/api/settings/auth", b).await;
            assert_eq!(r.brief(), no(400, "invalid_body"), "{b}");
            assert!(r.json()["message"].as_str().unwrap().contains(path) && !r.text.contains("cafebabe"), "{r:?}");
        }
        assert!(!x.d.join("core.json").exists());
        let r = x.with(&c, "PUT", "/api/settings/auth", r#"{"sessionTtlHours":2}"#).await;
        assert_eq!((r.status, r.json()), (200, json!({"sessionTtlHours": 2, "apiKey": false})));
        assert_eq!(x.with(&c, "GET", "/api/settings", "").await.json(), json!({"auth": {"sessionTtlHours": 2, "apiKey": false}}));
        // Открытой сессии — тоже; срок — от последнего запроса.
        advance(hours(1)).await;
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
        advance(hours(2) - Duration::from_secs(1)).await;
        assert_eq!(x.with(&c, "GET", "/api/auth/status", "").await.json()["authenticated"], true);
        advance(Duration::from_secs(1)).await;
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
    }

    // Новый срок — и после перезапуска. Мутация: `open` с умолчанием вместо прочитанного → красный.
    #[tokio::test(start_paused = true)]
    async fn settings_auth_ttl_survives_restart() {
        let mut x = hx().await;
        let c = x.cookie().await;
        assert_eq!(x.with(&c, "PUT", "/api/settings/auth", r#"{"sessionTtlHours":48}"#).await.status, 200);
        advance(hours(47)).await;
        x.restart();
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
    }

    // Мутация: применять и сообщать без записи (`Unchanged` как `Written`) → красный.
    #[tokio::test(start_paused = true)]
    async fn settings_auth_same_value_not_written() {
        let x = hx().await;
        let c = x.cookie().await;
        let put = async |n: u16| x.with(&c, "PUT", "/api/settings/auth", &json!({"sessionTtlHours": n}).to_string()).await.status;
        // Умолчание — то же значение: файла не появилось.
        assert_eq!(put(24).await, 200);
        assert!(!x.d.join("core.json").exists());
        assert_eq!(put(5).await, 200);
        let (was, mut events) = (x.core_json(), x.w.bus.tap());
        assert_eq!(put(5).await, 200);
        assert_eq!((x.core_json(), event(&mut events)), (was, None));
    }

    // Мутация: снять публикацию → красный.
    #[tokio::test(start_paused = true)]
    async fn settings_change_publishes_invalidation() {
        let x = hx().await;
        let c = x.cookie().await;
        let mut events = x.w.bus.tap();
        for (m, p, b) in [("PUT", "/api/settings/auth", r#"{"sessionTtlHours":2}"#), ("POST", "/api/auth/key", ""), ("DELETE", "/api/auth/key", "")] {
            assert!(x.with(&c, m, p, b).await.status < 300);
            assert_eq!(event(&mut events), Some(("settings".to_owned(), "changed".to_owned())), "{m} {p}");
            assert_eq!(event(&mut events), None);
        }
        // До панели событие доходит.
        let mut stream = x.stream(LAN, "GET", "/api/events", &[("cookie", &c)], "").await.into_body();
        let mut frame = async || String::from_utf8(stream.frame().await.unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
        assert_eq!(frame().await, "retry: 2000\n\n");
        assert!(frame().await.contains("connected"));
        x.with(&c, "POST", "/api/auth/key", "").await;
        assert_eq!(frame().await, "event: resource:invalidated\ndata: {\"reason\":\"changed\",\"resource\":\"settings\"}\n\n");
    }
}
