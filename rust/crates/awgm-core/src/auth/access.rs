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
    mod login;
    mod limit;
    mod session;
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
    use crate::module::Modules;
    use crate::ndms::hooks::{HOOKS_CAP, Hook, HookKind};
    use crate::testutil::{FakeNdms, Reply, TmpDir, app, guarded, read_req, resp};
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
        let base = app(&w, &d, tunnels, Modules::fixed(Vec::new()), x.clone());
        let app_of = Box::new(move |x: Access| {
            let app = App { access: x.clone(), ..base.clone() };
            guarded(api(app), x.auth, base.modules.clone())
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
}
