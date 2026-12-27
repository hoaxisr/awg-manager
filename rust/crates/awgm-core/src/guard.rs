//! Допуск запроса к API панели (B7, П1): правило `Host`, источник запроса, класс пути, кто вошёл. Стоит до
//! маршрутизации: без входа несуществующий путь неотличим от существующего.

use std::net::{Ipv4Addr, Ipv6Addr};

use awgm_proto::error::Code;
use awgm_proto::manifest::plain_path;
use axum::extract::Request;
use axum::http::header::{AUTHORIZATION, COOKIE, HOST, HeaderMap, UPGRADE};
use axum::http::uri::Authority;
use axum::http::{Method, Uri};

use crate::auth::Auth;
use crate::auth::limit::Peer;
use crate::auth::session::{self, Lease, Lookup};
use crate::http::ApiError;
use crate::module::proxy::websocket;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Вход ещё не нужен.
    Open,
    /// Путь модуля, доступный без сессии (ADR-0024 п.4).
    Public,
    Guarded,
}

/// `public` — префиксы манифестов: путь равен префиксу или продолжает его через `/`. Путь не `plain_path` не
/// публичный: модуль получит его как есть, а как разберёт — ядру неизвестно.
pub fn class(method: &Method, path: &str, public: &[String]) -> Class {
    if matches!((method.as_str(), path), ("GET", "/api/auth/status") | ("POST", "/api/auth/login" | "/api/auth/logout" | "/api/listen/confirm")) {
        return Class::Open;
    }
    let covers = |p: &String| path.strip_prefix(p.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    if plain_path(path) && public.iter().any(covers) { Class::Public } else { Class::Guarded }
}

/// С чьей страницы запрос.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Own,
    Foreign,
    /// Свидетельств нет: не браузер или KeenDNS, который стирает `Origin` и `Referer`.
    Absent,
}

/// Чужое свидетельство перевешивает свои. Пустой заголовок — стёртый; повторённый браузер не шлёт.
pub fn source(h: &HeaderMap, host: &Authority) -> Source {
    let own = |name: &str, v: &str| {
        if name == "sec-fetch-site" {
            return v == "same-origin";
        }
        let Some((scheme, at)) = v.split_once("://") else { return false };
        // Узел `Referer` — до пути: дальше чужая страница пишет что угодно.
        let at = if name == "referer" { at.split(['/', '?', '#']).next().unwrap_or_default() } else { at };
        same(scheme, at, host)
    };
    let mut found = Source::Absent;
    for name in ["origin", "sec-fetch-site", "referer"] {
        let mut all = h.get_all(name).iter();
        let Some(v) = all.next() else { continue };
        if all.next().is_some() {
            return Source::Foreign;
        }
        if v.is_empty() {
            continue;
        }
        if !v.to_str().is_ok_and(|v| own(name, v)) {
            return Source::Foreign;
        }
        found = Source::Own;
    }
    found
}

/// `at` — узел и порт `host`. Порт не назван — по схеме страницы у обоих: за прокси с TLS схему запроса
/// видно только по ней.
fn same(scheme: &str, at: &str, host: &Authority) -> bool {
    let default = match scheme {
        "http" => 80,
        "https" => 443,
        _ => return false,
    };
    let Ok(at) = Authority::try_from(at) else { return false };
    at.host().eq_ignore_ascii_case(host.host()) && port(&at, default).is_some_and(|p| port(host, default) == Some(p))
}

/// `None` — после узла не порт, перед узлом — имя пользователя. `parse` берёт и `+80`.
fn port(a: &Authority, default: u16) -> Option<u16> {
    match a.as_str().strip_prefix(a.host())? {
        "" => Some(default),
        p => p.strip_prefix(':').filter(|p| p.bytes().all(|b| b.is_ascii_digit()))?.parse().ok(),
    }
}

/// Имя узла без порта (Р3 (б)). Через прокси роутера — любое; напрямую — IP-адрес, `localhost` и
/// `my.keenetic.net`.
pub fn host_allowed(h: &str, peer: &Peer) -> bool {
    let ip = match h.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().is_ok(),
        None => h.parse::<Ipv4Addr>().is_ok(),
    };
    ip || peer.proxied() || ["localhost", "my.keenetic.net"].iter().any(|n| h.eq_ignore_ascii_case(n))
}

/// Правило `Host`: заголовок один, в нём только узел и порт, узел допустим, а узел в строке запроса, если
/// назван, — тот же. `admit` зовёт его сам; отдельно — для ответов до допуска.
pub fn host(req: &Request, peer: &Peer) -> Result<Authority, ApiError> {
    let mut all = req.headers().get_all(HOST).iter();
    let one = match (all.next(), all.next()) {
        (Some(h), None) => Authority::try_from(h.as_bytes()).ok(),
        _ => None,
    };
    one.filter(|h| port(h, 80).is_some())
        .filter(|h| req.uri().authority().is_none_or(|a| a == h) && host_allowed(h.host(), peer))
        .ok_or_else(|| forbidden("host", "откройте панель по адресу роутера"))
}

/// Панель различает отказы по `reason`: что сделать пользователю, у них разное.
fn forbidden(reason: &str, message: &str) -> ApiError {
    ApiError::new(Code::Forbidden, message).with_details(serde_json::json!({ "reason": reason }))
}

/// Кем допущен запрос; лежит в его extensions.
#[derive(Clone)]
pub enum Entry {
    Session(Lease),
    Key(Lease),
    Public,
    Open,
}

impl Entry {
    pub fn lease(&self) -> Option<&Lease> {
        match self {
            Entry::Session(l) | Entry::Key(l) => Some(l),
            Entry::Public | Entry::Open => None,
        }
    }

    /// Конец входа: до него живут потоки, открытые запросом. Без входа не наступает.
    pub fn ended(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let ended = self.lease().map(Lease::ended);
        async move {
            match ended {
                Some(e) => e.await,
                None => std::future::pending().await,
            }
        }
    }
}

/// Допускает запрос: кладёт в него `Entry`, вынимает билет, у публичных путей снимает `Cookie`.
pub fn admit(auth: &Auth, public: &[String], peer: &Peer, req: &mut Request) -> Result<(), ApiError> {
    let host = host(req, peer)?;
    let read = matches!(*req.method(), Method::GET | Method::HEAD);
    // Чтение чужая страница начать может, но ответа не увидит; рукопожатие WebSocket — тоже GET, а ответ виден.
    let source = if read && !req.headers().contains_key(UPGRADE) { Source::Own } else { source(req.headers(), &host) };
    // До счётчиков: чужая страница не займёт попытки своего посетителя.
    if source == Source::Foreign {
        return Err(forbidden("cross_site", "запрос с чужой страницы"));
    }
    // Билет вынут и погашен у любого запроса: дальше — в журналы и к модулю — живой не идёт.
    let ticket = take_ticket(req.uri_mut()).map(|t| auth.sessions.redeem(&t));
    let entry = match class(req.method(), req.uri().path(), public) {
        Class::Open => {
            known(source)?;
            Entry::Open
        }
        Class::Public => {
            req.headers_mut().remove(COOKIE);
            Entry::Public
        }
        Class::Guarded => identify(auth, peer, source, ticket, req)?,
    };
    req.extensions_mut().insert(entry);
    Ok(())
}

/// Р4 (а): без свидетельств — только по ключу или билету.
fn known(s: Source) -> Result<(), ApiError> {
    if s == Source::Absent {
        return Err(forbidden("no_origin", "неизвестно, с какой страницы запрос: нужен заголовок Origin с адресом панели или ключ API"));
    }
    Ok(())
}

/// Кто вошёл (П4). Билет в рукопожатии решает один: его просят на каждое соединение заново. Вне рукопожатия он
/// не действует.
fn identify(auth: &Auth, peer: &Peer, source: Source, ticket: Option<Lookup>, req: &Request) -> Result<Entry, ApiError> {
    if let Some(found) = ticket
        && websocket(req)
    {
        return live(found).ok_or_else(|| ApiError::new(Code::AuthRequired, "билет использован или просрочен"));
    }
    if let Some(key) = bearer(req.headers()) {
        if let Some(lease) = auth.enter_by_key(key) {
            return Ok(Entry::Key(lease));
        }
        auth.key_refused(peer)?;
    }
    let mut tokens = tokens(req.headers()).peekable();
    tokens.peek().ok_or_else(|| ApiError::new(Code::AuthRequired, "нужен вход в панель"))?;
    known(source)?;
    // Продлевается только найденная: поиск на ней и кончается.
    tokens.find_map(|t| live(auth.sessions.lookup(t))).ok_or_else(|| ApiError::new(Code::SessionExpired, "сессия закончилась, войдите снова"))
}

fn live(l: Lookup) -> Option<Entry> {
    match l {
        Lookup::Live(lease) => Some(Entry::Session(lease)),
        Lookup::Gone => None,
    }
}

/// Ключ из `Authorization: Bearer`; пустой — тоже предъявлен. Прочие схемы и стёртый заголовок — не ключ.
fn bearer(h: &HeaderMap) -> Option<&str> {
    let v = h.get(AUTHORIZATION)?.as_bytes();
    let (scheme, key) = v.split_at(v.iter().position(|b| *b == b' ').unwrap_or(v.len()));
    scheme.eq_ignore_ascii_case(b"bearer").then(|| str::from_utf8(key.trim_ascii()).unwrap_or_default())
}

/// Сколько значений с нашим именем смотреть: своё у браузера одно, остальные — соседних сервисов. Те ставят их на
/// каждый уровень пути, а браузер шлёт cookie длинных путей первыми.
const COOKIES_MAX: usize = 32;

/// Токены сессии из `Cookie`, первые `COOKIES_MAX`: значение с нашим именем может поставить и соседний сервис того
/// же имени узла. По байтам: чужие cookie бывают и не ASCII.
pub fn tokens(h: &HeaderMap) -> impl Iterator<Item = &str> {
    let ours = h.get_all(COOKIE).iter().flat_map(|v| v.as_bytes().split(|b| *b == b';')).filter_map(|c| {
        let v = c.trim_ascii().strip_prefix(session::COOKIE.as_bytes())?.strip_prefix(b"=")?;
        str::from_utf8(v).ok()
    });
    ours.take(COOKIES_MAX)
}

/// Вынимает из строки запроса все `ticket=` (П16); билет — первый: страница панели шлёт один.
fn take_ticket(uri: &mut Uri) -> Option<String> {
    let query = uri.query()?;
    let ticket = query.split('&').find_map(|p| p.strip_prefix("ticket="))?.to_owned();
    let rest: Vec<&str> = query.split('&').filter(|p| !p.starts_with("ticket=")).collect();
    let sep = if rest.is_empty() { "" } else { "?" };
    let left = format!("{}{sep}{}", uri.path(), rest.join("&"));
    let mut parts = uri.clone().into_parts();
    parts.path_and_query = Some(left.try_into().expect("часть годной строки запроса годна"));
    *uri = Uri::from_parts(parts).expect("узел и схема прежние");
    Some(ticket)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::HeaderValue;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{any, get, post};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::time::{advance, timeout};
    use tower::ServiceExt;

    use super::*;
    use crate::auth::{self, session::{Sessions, Who}};
    use crate::data::{CORE_SCHEMA, CoreData};
    use crate::module::{Modules, test_module};
    use crate::testutil::{TmpDir, guarded};

    const HOUR: Duration = Duration::from_secs(3600);
    const ADDR: &str = "192.168.1.1:2222";
    const OWN: (&str, &str) = ("origin", "http://192.168.1.1:2222");
    const FOREIGN: (&str, &str) = ("origin", "http://evil.example");
    const KEY: &str = "Bearer abc";
    /// Рукопожатие WebSocket — вместе.
    const UP: (&str, &str) = ("upgrade", "websocket");
    const CONN: (&str, &str) = ("connection", "Upgrade");
    /// sha256 от «abc» (FIPS 180-4).
    const KEY_HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn peer(remote: &str, local: &str) -> Peer {
        Peer { remote: format!("{remote}:40000").parse().unwrap(), local: format!("{local}:2222").parse().unwrap() }
    }

    fn lan() -> Peer {
        peer("192.168.1.5", "192.168.1.1")
    }

    struct Hx {
        _d: TmpDir,
        store: awgm_store::StoreHandle<CoreData>,
        auth: Auth,
    }

    async fn hx() -> Hx {
        let d = TmpDir::new("guard");
        let store = awgm_store::load::<CoreData>(d.join("core.json"), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
        let (sessions, _) = Sessions::load(d.join("run/auth.json"), HOUR, || 1_000);
        Hx { auth: Auth::new(sessions, store.clone()), store, _d: d }
    }

    impl Hx {
        async fn issue_key(&self) {
            self.store.update(|c| {
                c.settings.auth.api_key_hash = Some(KEY_HASH.into());
                Ok::<(), ()>(())
            }).await.unwrap();
        }

        /// Живая сессия: токен и её `Cookie`.
        fn login(&self) -> (String, String) {
            let t = self.auth.sessions.create(Who { login: "admin".into(), method: session::Method::Router }, None);
            let c = format!("lang=ru; awgm_session={t}");
            (t, c)
        }

        async fn admit(&self, public: &[&str], req: &mut Request) -> Result<Entry, (u16, String, Value)> {
            self.admit_from(&lan(), public, req).await
        }

        async fn admit_from(&self, peer: &Peer, public: &[&str], req: &mut Request) -> Result<Entry, (u16, String, Value)> {
            let public: Vec<String> = public.iter().map(|p| (*p).to_owned()).collect();
            match admit(&self.auth, &public, peer, req) {
                Ok(()) => Ok(req.extensions().get::<Entry>().expect("допущенный несёт Entry").clone()),
                Err(e) => {
                    assert!(req.extensions().get::<Entry>().is_none());
                    Err(answer(e.into_response()).await)
                }
            }
        }
    }

    /// Статус, код и подробности отказа.
    async fn answer(r: Response) -> (u16, String, Value) {
        let status = r.status().as_u16();
        let b = r.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&b).unwrap_or_default();
        (status, v["code"].as_str().unwrap_or_default().to_owned(), v["details"].clone())
    }

    fn req(method: &str, uri: &str, headers: &[(&str, &str)]) -> Request {
        let mut r = Request::builder().method(method).uri(uri).header("host", ADDR);
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        r.body(Body::empty()).unwrap()
    }

    fn name(e: &Entry) -> &'static str {
        match e {
            Entry::Session(..) => "session",
            Entry::Key(_) => "key",
            Entry::Public => "public",
            Entry::Open => "open",
        }
    }

    /// Исход коротко: кем допущен или код отказа.
    fn brief(r: &Result<Entry, (u16, String, Value)>) -> (u16, &str) {
        match r {
            Ok(e) => (200, name(e)),
            Err((s, code, _)) => (*s, code),
        }
    }

    const FORBIDDEN: (u16, &str) = (403, "forbidden");
    const AUTH_REQUIRED: (u16, &str) = (401, "auth_required");
    const SESSION_EXPIRED: (u16, &str) = (401, "session_expired");

    async fn ended(l: &Lease) -> bool {
        timeout(Duration::from_millis(1), l.ended()).await.is_ok()
    }

    #[test]
    fn source_evidence_table() {
        const O: &str = "origin";
        const S: &str = "sec-fetch-site";
        const R: &str = "referer";
        const H: &str = "127.0.0.1:8090";
        use Source::{Absent, Foreign, Own};
        /// `Host`, заголовки, исход.
        type Case = (&'static str, &'static [(&'static str, &'static str)], Source);
        let table: &[Case] = &[
            (H, &[(O, "http://127.0.0.1:8090")], Own),
            (H, &[(O, "http://evil.example")], Foreign),
            (H, &[(O, "http://evil.example:8090")], Foreign),
            (H, &[(O, "http://127.0.0.1")], Foreign),
            (H, &[(O, "http://127.0.0.1:80")], Foreign),
            (H, &[(O, "http://192.168.1.1:8090")], Foreign),
            (H, &[(O, "null")], Foreign),
            (H, &[(O, "127.0.0.1:8090")], Foreign),
            (H, &[(O, "ftp://127.0.0.1:8090")], Foreign),
            (H, &[(O, "http://127.0.0.1:8090/")], Foreign),
            (H, &[(O, "http://x@127.0.0.1:8090")], Foreign),
            (H, &[(O, "http://127.0.0.1:")], Foreign),
            (H, &[(O, "http://127.0.0.1:+8090")], Foreign),
            ("127.0.0.1:", &[(O, "http://127.0.0.1:")], Foreign),
            ("127.0.0.1:+8090", &[(O, "http://127.0.0.1:8090")], Foreign),
            // Повтор — отказ, даже если оба свои.
            (H, &[(O, "http://127.0.0.1:8090"), (O, "http://127.0.0.1:8090")], Foreign),
            (H, &[(O, "http://127.0.0.1:8090"), (O, "http://evil.example")], Foreign),
            (H, &[(O, ""), (O, "http://127.0.0.1:8090")], Foreign),
            // KeenDNS стирает `Origin` и `Referer`.
            (H, &[(O, ""), (S, "same-origin"), (R, "")], Own),
            (H, &[(S, "same-origin")], Own),
            (H, &[(O, ""), (S, ""), (R, "")], Absent),
            (H, &[(O, "")], Absent),
            (H, &[], Absent),
            (H, &[(S, "same-site")], Foreign),
            (H, &[(S, "cross-site")], Foreign),
            (H, &[(S, "none")], Foreign),
            (H, &[(S, "x")], Foreign),
            (H, &[(S, "same-origin"), (S, "same-origin")], Foreign),
            (H, &[(R, "http://127.0.0.1:8090/tunnels?x=1#y")], Own),
            (H, &[(R, "http://127.0.0.1:8090")], Own),
            (H, &[(R, "http://127.0.0.1:8090?x=/")], Own),
            (H, &[(R, "http://evil.example/http://127.0.0.1:8090/")], Foreign),
            (H, &[(R, "http://evil.example?http://127.0.0.1:8090")], Foreign),
            (H, &[(R, "http://evil.example#@127.0.0.1:8090/")], Foreign),
            (H, &[(R, "http://127.0.0.1:8090@evil.example/")], Foreign),
            (H, &[(R, "about:blank")], Foreign),
            // Одно чужое перевешивает свои.
            (H, &[(O, "http://127.0.0.1:8090"), (S, "cross-site")], Foreign),
            (H, &[(O, "http://127.0.0.1:8090"), (S, "same-origin"), (R, "http://evil.example/")], Foreign),
            (H, &[(O, "http://evil.example"), (S, "same-origin")], Foreign),
            // Порт по умолчанию — по схеме страницы.
            ("h:80", &[(O, "http://h")], Own),
            ("h", &[(O, "http://h:80")], Own),
            ("h", &[(O, "http://h")], Own),
            ("h:443", &[(O, "https://h")], Own),
            ("h", &[(O, "https://h")], Own),
            ("h:443", &[(O, "http://h")], Foreign),
            ("h:80", &[(O, "https://h")], Foreign),
            ("[::1]:8090", &[(O, "http://[::1]:8090")], Own),
            ("[::1]:8090", &[(O, "http://[::2]:8090")], Foreign),
            ("LocalHost:8090", &[(O, "http://localhost:8090")], Own),
        ];
        for (host, headers, want) in table {
            let mut h = HeaderMap::new();
            for (k, v) in *headers {
                h.append(*k, HeaderValue::from_static(v));
            }
            assert_eq!(source(&h, &host.parse().unwrap()), *want, "{host} {headers:?}");
        }
    }

    // Узел запроса один и назван. Мутации: не требовать `Host`; брать первый из двух; не сверять строку запроса.
    #[test]
    fn host_header_single_and_matches_request_line() {
        let ask = |uri: &str, hosts: &[&str]| {
            let mut r = Request::builder().uri(uri);
            for h in hosts {
                r = r.header("host", *h);
            }
            host(&r.body(Body::empty()).unwrap(), &lan()).ok().map(|a| a.to_string())
        };
        assert_eq!(ask("/x", &[ADDR]).as_deref(), Some(ADDR));
        assert_eq!(ask("/x", &[]), None);
        assert_eq!(ask("/x", &[""]), None);
        assert_eq!(ask("/x", &[ADDR, ADDR]), None);
        assert_eq!(ask("http://192.168.1.1:2222/x", &[ADDR]).as_deref(), Some(ADDR));
        assert_eq!(ask("http://192.168.1.2:2222/x", &[ADDR]), None);
        assert_eq!(ask("http://192.168.1.1/x", &[ADDR]), None);
        assert_eq!(ask("http://192.168.1.1:2222/x", &[]), None);
        // Имя пользователя и негодный порт.
        for h in ["x@192.168.1.1:2222", "x@192.168.1.1", "192.168.1.1:99999", "192.168.1.1:", "192.168.1.1:+80", "[::1]:x"] {
            assert_eq!(ask("/x", &[h]), None, "{h}");
        }
    }

    #[test]
    fn host_rule_by_peer() {
        let ok = |h: &str, p: &Peer| host(&Request::builder().uri("/x").header("host", h).body(Body::empty()).unwrap(), p).is_ok();
        for h in ["192.168.1.1:2222", "192.168.1.1", "[fe80::1]:2222", "[::1]", "localhost", "LocalHost:2222", "my.keenetic.net", "My.Keenetic.Net:2222"] {
            assert!(ok(h, &lan()), "{h}");
        }
        let names = ["name.keenetic.pro", "evil.example", "my.keenetic.net.evil.example", "xmy.keenetic.net", "127.0.0.1.evil.example", "localhost.evil.example:2222", "[evil]"];
        for h in names {
            assert!(!ok(h, &lan()), "{h}");
        }
        // Прокси роутера: с loopback и с адреса самого роутера.
        for p in [peer("127.0.0.1", "127.0.0.1"), peer("192.168.1.1", "192.168.1.1")] {
            for h in ["name.keenetic.pro", "192.168.1.1:2222", "evil.example"] {
                assert!(ok(h, &p), "{h}");
            }
        }
    }

    // Правило `Host` — часть допуска, а не дело вызывающего. Мутация: `admit` разбирает заголовок сам, без `host`.
    #[tokio::test(start_paused = true)]
    async fn guard_admit_applies_the_host_rule() {
        let x = hx().await;
        x.issue_key().await;
        let (_, cookie) = x.login();
        let (c, key, up) = (("cookie", cookie.as_str()), ("authorization", KEY), ("upgrade", "websocket"));
        let evil = ("origin", "http://evil.example");
        let ask = |m: &str, uri: &str, hosts: &[&'static str], headers: &[(&str, &str)]| {
            let mut r = req(m, uri, headers);
            r.headers_mut().remove("host");
            for h in hosts {
                r.headers_mut().append("host", HeaderValue::from_static(h));
            }
            r
        };
        const RPC: &str = "/api/m/mcp/rpc";
        let router = peer("127.0.0.1", "127.0.0.1");
        for (m, uri, headers, who) in [
            ("GET", "/api/tunnels", &[c][..], "session"),
            ("POST", "/api/tunnels", &[c, evil], "session"),
            ("GET", "/api/m/terminal/ws", &[c, evil, up], "session"),
            ("GET", "/api/tunnels", &[key], "key"),
            ("POST", "/api/tunnels", &[key, evil], "key"),
            ("POST", "/api/auth/login", &[evil], "open"),
            ("POST", RPC, &[evil], "public"),
        ] {
            let mut r = ask(m, uri, &["evil.example"], headers);
            assert_eq!(brief(&x.admit(&[RPC], &mut r).await), FORBIDDEN, "{m} {uri} {who}");
            // Через прокси роутера имя любое: отказ выше — именно за него.
            let mut r = ask(m, uri, &["evil.example"], headers);
            assert_eq!(brief(&x.admit_from(&router, &[RPC], &mut r).await), (200, who), "{m} {uri} {who}");
        }
        for headers in [&[c][..], &[key]] {
            for (uri, hosts) in [("/api/tunnels", &[ADDR, ADDR][..]), ("/api/tunnels", &[]), ("http://192.168.1.2:2222/api/tunnels", &[ADDR])] {
                assert_eq!(brief(&x.admit(&[], &mut ask("GET", uri, hosts, headers)).await), FORBIDDEN, "{uri} {hosts:?}");
            }
        }
    }

    // Мутации: отказ без `reason`; причины переставлены.
    #[tokio::test(start_paused = true)]
    async fn guard_forbidden_names_the_reason() {
        let x = hx().await;
        let (_, cookie) = x.login();
        let c = ("cookie", cookie.as_str());
        let mut evil = req("POST", "/api/tunnels", &[c, OWN]);
        evil.headers_mut().insert("host", HeaderValue::from_static("evil.example"));
        for (mut r, reason) in [
            (evil, "host"),
            (req("POST", "/api/tunnels", &[c, FOREIGN]), "cross_site"),
            (req("POST", "/api/tunnels", &[c]), "no_origin"),
            (req("POST", "/api/auth/login", &[]), "no_origin"),
        ] {
            let Err((s, code, details)) = x.admit(&[], &mut r).await else { panic!("допущен: {reason}") };
            assert_eq!(((s, code.as_str()), details), (FORBIDDEN, json!({"reason": reason})));
        }
    }

    #[test]
    fn guard_open_list_is_exact() {
        let class = |m: &str, p: &str| class(&m.parse().unwrap(), p, &[]);
        for (m, p) in [("GET", "/api/auth/status"), ("POST", "/api/auth/login"), ("POST", "/api/auth/logout"), ("POST", "/api/listen/confirm")] {
            assert_eq!(class(m, p), Class::Open, "{m} {p}");
        }
        for (m, p) in [
            ("GET", "/api/auth/login"),
            ("POST", "/api/auth/status"),
            ("HEAD", "/api/auth/status"),
            ("GET", "/api/auth/logout"),
            ("POST", "/api/auth/key"),
            ("POST", "/api/auth/ticket"),
            ("POST", "/api/auth/login/x"),
            ("GET", "/api/auth/status/"),
            ("GET", "/api/auth//status"),
            ("GET", "/api/auth/%73tatus"),
            ("GET", "/"), ("GET", "/api/listen/confirm"), ("POST", "/api/listen"), ("POST", "/api/listen/confirm/x"),
        ] {
            assert_eq!(class(m, p), Class::Guarded, "{m} {p}");
        }
    }

    #[test]
    fn guard_public_prefix_boundaries() {
        let public = ["/api/m/mcp/rpc".to_owned()];
        for p in ["/api/m/mcp/rpc", "/api/m/mcp/rpc/", "/api/m/mcp/rpc/a", "/api/m/mcp/rpc/a/b"] {
            for m in [Method::GET, Method::POST, Method::DELETE] {
                assert_eq!(class(&m, p, &public), Class::Public, "{p}");
            }
        }
        for p in [
            "/api/m/mcp/rpcx",
            "/api/m/mcp/rp",
            "/api/m/mcp",
            "/api/m/mcp/state",
            "/x/api/m/mcp/rpc",
            "/api/m/mcp/rpc/../state",
            "/api/m/mcp//rpc",
            "/api/m/mcp/rpc//a",
            "/api/m/mcp/rpc/%2e%2e/state",
            "/api/m/mcp/rpc/%2Fx",
            "/api/m/mcp/rpc;a",
            "/api/m/mcp/rpc/;a",
            "/api/m/mcp/rpc\\x",
            "/api/m/mcp/rpc/\\x",
            "/api/m/mcp/rpc/.",
            "/api/m/mcp/rpc/./state",
            "/api/m/mcp/rpc/．．/state",
            "/api/m/mcp/rpc/я",
        ] {
            assert_eq!(class(&Method::GET, p, &public), Class::Guarded, "{p}");
        }
        assert_eq!(class(&Method::GET, "/api/m/mcp/rpc", &[]), Class::Guarded);
    }

    // Манифест таких записей не пускает; дошедшая открывает только саму себя, не весь модуль. Мутация: срезать
    // «/» записи.
    #[test]
    fn guard_public_entry_with_trailing_slash_covers_nothing_below() {
        for entry in ["/api/m/x/", "/api/m/x/rpc/"] {
            for below in ["a", "a/b", "/a", "../state"] {
                assert_eq!(class(&Method::GET, &format!("{entry}{below}"), &[entry.to_owned()]), Class::Guarded, "{entry}{below}");
            }
        }
        assert_eq!(class(&Method::GET, "/api/m/x/rpc", &["/api/m/x/rpc/".to_owned()]), Class::Guarded);
    }

    /// Полный маршрутизатор в миниатюре: отвечает, кем допущен запрос и что в нём осталось.
    fn full() -> Router {
        async fn seen(r: Request) -> axum::Json<Value> {
            let h = |n: &str| r.headers().get(n).map(|v| v.to_str().unwrap().to_owned());
            axum::Json(json!([name(r.extensions().get::<Entry>().unwrap()), h("cookie"), h("authorization")]))
        }
        Router::new()
            .route("/api/tunnels", get(seen))
            .route("/api/modules", post(seen))
            .route("/api/m/{name}/{*rest}", any(seen))
            .fallback(|| async { ApiError::new(Code::NotFound, "нет такого пути") })
    }

    async fn through(stack: &Router, mut r: Request) -> Response {
        r.extensions_mut().insert(ConnectInfo(lan()));
        stack.clone().oneshot(r).await.unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn guard_everything_guarded_by_default() {
        let x = hx().await;
        let stack = guarded(full(), x.auth.clone(), Modules::fixed(Vec::new()));
        let (_, cookie) = x.login();
        let all = [("GET", "/api/tunnels", 200), ("POST", "/api/modules", 200), ("GET", "/api/m/hello/state", 200), ("GET", "/api/nope", 404)];
        for (m, p, there) in all {
            let (s, code, _) = answer(through(&stack, req(m, p, &[])).await).await;
            assert_eq!((s, code.as_str()), AUTH_REQUIRED, "{m} {p}");
            let r = through(&stack, req(m, p, &[OWN, ("cookie", &cookie)])).await;
            assert_eq!(r.status().as_u16(), there, "{m} {p}");
        }
    }

    // Пути — из манифестов модулей. Мутация: `public_paths` пуст.
    #[tokio::test(start_paused = true)]
    async fn guard_public_paths_come_from_manifests() {
        let x = hx().await;
        let d = TmpDir::new("guard-mods");
        let with = |n: &str| {
            let mut i = test_module(&d, n, "exit 0");
            std::sync::Arc::make_mut(&mut i.manifest).public = vec![format!("/api/m/{n}/rpc")];
            i
        };
        let (aa, bb) = (with("aa"), with("bb"));
        let modules = Modules::fixed(vec![(aa, None), (bb, None)]);
        assert_eq!(modules.public_paths(), ["/api/m/aa/rpc", "/api/m/bb/rpc"]);

        let stack = guarded(full(), x.auth.clone(), modules);
        let (_, cookie) = x.login();
        let r = through(&stack, req("POST", "/api/m/aa/rpc/x", &[("cookie", &cookie), ("authorization", "Bearer module")])).await;
        assert_eq!(r.status().as_u16(), 200);
        let b = r.into_body().collect().await.unwrap().to_bytes();
        // `Cookie` модулю не идёт, `Authorization` — его.
        assert_eq!(serde_json::from_slice::<Value>(&b).unwrap(), json!(["public", null, "Bearer module"]));
        assert_eq!(through(&stack, req("POST", "/api/m/aa/state", &[])).await.status().as_u16(), 401);
    }

    #[tokio::test(start_paused = true)]
    async fn guard_public_passes_without_any_source_header() {
        let x = hx().await;
        let public = ["/api/m/mcp/rpc"];
        assert_eq!(brief(&x.admit(&public, &mut req("POST", "/api/m/mcp/rpc", &[])).await), (200, "public"));
        assert_eq!(brief(&x.admit(&public, &mut req("POST", "/api/m/mcp/rpc", &[FOREIGN])).await), FORBIDDEN);
        // Ключ модуля — не ключ панели: сколько бы раз ни не подошёл, попыток не тратит (ADR-0024 п.4).
        for _ in 0..10 {
            let mut r = req("POST", "/api/m/mcp/rpc", &[("authorization", "Bearer module")]);
            assert_eq!(brief(&x.admit(&public, &mut r).await), (200, "public"));
        }
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("authorization", "Bearer no")])).await), AUTH_REQUIRED);
    }

    // Билет не входит и до модуля живым не доходит и там, где вход не нужен. Мутация: вынимать только у `Guarded`.
    #[tokio::test(start_paused = true)]
    async fn guard_ticket_is_spent_on_open_and_public_paths() {
        let x = hx().await;
        let (token, _) = x.login();
        let ws = [UP, CONN];
        for (m, path, headers, want) in [("GET", "/api/m/mcp/rpc", &ws[..], "public"), ("POST", "/api/m/mcp/rpc", &[], "public"), ("GET", "/api/auth/status", &[], "open")] {
            let ticket = x.auth.sessions.ticket(&token).unwrap();
            let mut r = req(m, &format!("{path}?a=1&ticket={ticket}"), headers);
            assert_eq!(brief(&x.admit(&["/api/m/mcp/rpc"], &mut r).await), (200, want), "{m} {path}");
            assert_eq!(r.uri().to_string(), format!("{path}?a=1"), "{m}");
            assert!(matches!(x.auth.sessions.redeem(&ticket), Lookup::Gone), "{m} {path}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn guard_cookie_post_needs_own_source() {
        let x = hx().await;
        let (_, cookie) = x.login();
        let c = ("cookie", cookie.as_str());
        for m in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
            assert_eq!(brief(&x.admit(&[], &mut req(m, "/api/tunnels", &[c, OWN])).await), (200, "session"), "{m}");
            assert_eq!(brief(&x.admit(&[], &mut req(m, "/api/tunnels", &[c, FOREIGN])).await), FORBIDDEN, "{m}");
            assert_eq!(brief(&x.admit(&[], &mut req(m, "/api/tunnels", &[c])).await), FORBIDDEN, "{m}");
        }
        for m in ["GET", "HEAD"] {
            for site in [&[][..], &[FOREIGN], &[("sec-fetch-site", "cross-site")]] {
                assert_eq!(brief(&x.admit(&[], &mut req(m, "/api/tunnels", &[&[c], site].concat())).await), (200, "session"), "{m} {site:?}");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn guard_upgrade_needs_own_source() {
        let x = hx().await;
        let (_, cookie) = x.login();
        let (c, up) = (("cookie", cookie.as_str()), ("upgrade", "websocket"));
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/m/terminal/ws", &[c, up, FOREIGN])).await), FORBIDDEN);
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/m/terminal/ws", &[c, up])).await), FORBIDDEN);
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/m/terminal/ws", &[c, up, OWN])).await), (200, "session"));
    }

    #[tokio::test(start_paused = true)]
    async fn guard_upgrade_with_ticket() {
        let x = hx().await;
        let (token, cookie) = x.login();
        let ticket = x.auth.sessions.ticket(&token).unwrap();
        let uri = format!("/api/m/terminal/ws?cols=80&ticket={ticket}&rows=24");
        // Отклонённый запрос чужой страницы билета не гасит.
        assert_eq!(brief(&x.admit(&[], &mut req("GET", &uri, &[UP, CONN, FOREIGN])).await), FORBIDDEN);

        let mut r = req("GET", &uri, &[UP, CONN]);
        let Ok(Entry::Session(lease)) = x.admit(&[], &mut r).await else { panic!("билет не принят") };
        assert_eq!(r.uri(), "/api/m/terminal/ws?cols=80&rows=24");
        // Второй раз — отказ, даже с живой cookie.
        assert_eq!(brief(&x.admit(&[], &mut req("GET", &uri, &[UP, CONN])).await), AUTH_REQUIRED);
        assert_eq!(brief(&x.admit(&[], &mut req("GET", &uri, &[UP, CONN, OWN, ("cookie", &cookie)])).await), AUTH_REQUIRED);
        // Соединение живёт, пока жива сессия билета.
        assert!(!ended(&lease).await);
        x.auth.sessions.end(&token);
        assert!(ended(&lease).await);
    }

    // Не рукопожатие билетом не входит, но и дальше его не несёт: билет вынут и погашен. Мутации: не вынимать без
    // рукопожатия; вынимать, не гася; признать рукопожатием другой метод или протокол либо `Upgrade` без
    // `Connection` — прокси его модулю не отдаст; сверять источник только у рукопожатия.
    #[tokio::test(start_paused = true)]
    async fn guard_ticket_is_spent_outside_a_handshake() {
        let x = hx().await;
        x.issue_key().await;
        let (token, cookie) = x.login();
        let (c, key) = (("cookie", cookie.as_str()), ("authorization", KEY));
        for (m, headers, want) in [
            ("GET", &[][..], AUTH_REQUIRED),
            ("GET", &[c], (200, "session")),
            ("GET", &[key], (200, "key")),
            ("GET", &[("upgrade", "h2c"), CONN], AUTH_REQUIRED),
            ("GET", &[("upgrade", "websocketx"), CONN], AUTH_REQUIRED),
            ("GET", &[("upgrade", "x, websocket"), CONN], AUTH_REQUIRED),
            ("GET", &[UP], AUTH_REQUIRED),
            ("POST", &[UP, CONN], AUTH_REQUIRED),
            ("DELETE", &[UP, CONN, OWN], AUTH_REQUIRED),
            // Источник сверяется у любого `Upgrade`, не только у рукопожатия.
            ("GET", &[("upgrade", "h2c"), c], FORBIDDEN),
            ("GET", &[("upgrade", "x, websocket"), CONN, c], FORBIDDEN),
            ("GET", &[UP, c], FORBIDDEN),
            ("GET", &[("upgrade", "h2c"), c, OWN], (200, "session")),
        ] {
            let ticket = x.auth.sessions.ticket(&token).unwrap();
            let mut r = req(m, &format!("/api/m/terminal/ws?a=1&ticket={ticket}"), headers);
            assert_eq!(brief(&x.admit(&[], &mut r).await), want, "{m} {headers:?}");
            assert_eq!(r.uri(), "/api/m/terminal/ws?a=1", "{m} {headers:?}");
            assert!(matches!(x.auth.sessions.redeem(&ticket), Lookup::Gone), "{m} {headers:?}");
        }
        // Билет в запросе один — первый: он действует и гасится, остальные только вынимаются. Мутация: гасить все.
        let (a, b) = (x.auth.sessions.ticket(&token).unwrap(), x.auth.sessions.ticket(&token).unwrap());
        let mut r = req("GET", &format!("/api/m/terminal/ws?ticket={a}&ticket={b}"), &[UP, CONN]);
        assert_eq!(brief(&x.admit(&[], &mut r).await), (200, "session"));
        assert_eq!(r.uri(), "/api/m/terminal/ws");
        assert!(matches!(x.auth.sessions.redeem(&a), Lookup::Gone));
        let mut r = req("GET", &format!("/api/m/terminal/ws?ticket=x&ticket={b}"), &[UP, CONN]);
        assert_eq!(brief(&x.admit(&[], &mut r).await), AUTH_REQUIRED);
        assert_eq!(r.uri(), "/api/m/terminal/ws");
        let mut r = req("GET", &format!("/api/m/terminal/ws?ticket={b}"), &[UP, CONN]);
        assert_eq!(brief(&x.admit(&[], &mut r).await), (200, "session"));
    }

    #[test]
    fn guard_every_ticket_is_cut_from_the_query() {
        let take = |s: &str| {
            let mut u: Uri = s.parse().unwrap();
            let t = take_ticket(&mut u);
            (t.unwrap_or_default(), u.to_string())
        };
        for (uri, tickets, left) in [
            ("/ws?ticket=ab", "ab", "/ws"),
            ("/ws?a=1&ticket=ab", "ab", "/ws?a=1"),
            ("/ws?ticket=ab&a=%20&b", "ab", "/ws?a=%20&b"),
            ("/ws?ticket=ab&x=1&ticket=cd", "ab", "/ws?x=1"),
            ("http://h:1/ws?ticket=ab", "ab", "http://h:1/ws"),
            ("http://h:1?ticket=ab", "ab", "http://h:1/"),
            ("/ws?ticket=ab&имя=ё&%&", "ab", "/ws?имя=ё&%&"),
        ] {
            assert_eq!(take(uri), (tickets.to_owned(), left.to_owned()), "{uri}");
        }
        for same in ["*", "h:1", "/ws", "/ws?", "/ws?a=1", "/ws?xticket=ab&tickets=1"] {
            assert_eq!(take(same), (String::new(), same.to_owned()));
        }
    }

    // Мутация: без `COOKIES_MAX`.
    #[tokio::test(start_paused = true)]
    async fn guard_cookies_beyond_the_limit_are_not_looked_at() {
        let x = hx().await;
        let (token, _) = x.login();
        for (before, want) in [(31, (200, "session")), (32, SESSION_EXPIRED)] {
            let c = format!("{}awgm_session={token}", "awgm_session=bad; ".repeat(before));
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("cookie", &c)])).await), want, "{before}");
            // Считаются по запросу, а не по заголовку; чужие cookie — не в счёт.
            let bad = ("cookie", "a=1; awgm_session=bad; b=2");
            let mut all = vec![bad; before];
            all.push(("cookie", &c[c.len() - token.len() - "awgm_session=".len()..]));
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &all)).await), want, "{before}");
        }
    }

    // Соседний сервис на том же имени может поставить cookie с нашим именем: вход решает живая. Мутации: только
    // первая; только последняя; продлевать и прочие живые.
    #[tokio::test(start_paused = true)]
    async fn guard_any_live_cookie_enters() {
        let x = hx().await;
        let ((a, _), (b, _)) = (x.login(), x.login());
        for c in [format!("awgm_session=bad; awgm_session={a}"), format!("awgm_session={a}; awgm_session=bad"), format!("awgm_session=; x=1; awgm_session={a}; awgm_session=bad")] {
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("cookie", &c)])).await), (200, "session"), "{c}");
        }
        let mut two = req("GET", "/api/tunnels", &[("cookie", "awgm_session=bad"), ("cookie", &format!("awgm_session={a}"))]);
        assert_eq!(brief(&x.admit(&[], &mut two).await), (200, "session"));
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("cookie", "awgm_session=bad; awgm_session=no")])).await), SESSION_EXPIRED);
        // Продлевается только найденная.
        advance(HOUR - Duration::from_secs(1)).await;
        let c = format!("awgm_session={a}; awgm_session={b}");
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("cookie", &c)])).await), (200, "session"));
        advance(Duration::from_secs(1)).await;
        assert!(x.auth.sessions.peek(&a).is_some() && x.auth.sessions.peek(&b).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn guard_key_passes_without_source() {
        let x = hx().await;
        x.issue_key().await;
        for (m, scheme) in [("POST", "Bearer abc"), ("GET", "bearer abc"), ("DELETE", "BEARER  abc ")] {
            assert_eq!(brief(&x.admit(&[], &mut req(m, "/api/tunnels", &[("authorization", scheme)])).await), (200, "key"), "{m} {scheme}");
        }
        assert_eq!(brief(&x.admit(&[], &mut req("POST", "/api/tunnels", &[("authorization", KEY), FOREIGN])).await), FORBIDDEN);
        let Ok(Entry::Key(lease)) = x.admit(&[], &mut req("GET", "/api/events", &[("authorization", KEY)])).await else { panic!("ключ не принят") };
        assert!(!ended(&lease).await);
        x.auth.sessions.rotate_key();
        assert!(ended(&lease).await);
    }

    // Ключ отозван, пока его сверяли: аренда кончается вместе с ним. Мутация: аренда после сверки.
    #[tokio::test(start_paused = true)]
    async fn guard_key_revoked_during_check_ends_the_lease() {
        let x = hx().await;
        x.issue_key().await;
        let s = x.auth.sessions.clone();
        auth::AFTER_KEY_CHECK.set(Some(Box::new(move || s.rotate_key())));
        let Ok(Entry::Key(lease)) = x.admit(&[], &mut req("GET", "/api/events", &[("authorization", KEY)])).await else { panic!("ключ не принят") };
        assert!(auth::AFTER_KEY_CHECK.take().is_none(), "отзыва не было");
        assert!(ended(&lease).await);
    }

    #[tokio::test(start_paused = true)]
    async fn guard_wrong_key_counts_and_falls_to_cookie() {
        let x = hx().await;
        x.issue_key().await;
        let (_, cookie) = x.login();
        let (c, wrong) = (("cookie", cookie.as_str()), ("authorization", "Bearer abd"));
        // Чужая страница попыток не тратит.
        for _ in 0..10 {
            assert_eq!(brief(&x.admit(&[], &mut req("POST", "/api/tunnels", &[wrong, FOREIGN])).await), FORBIDDEN);
        }
        // Верный ключ между отказами их не прощает.
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[wrong, c])).await), (200, "session"));
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("authorization", KEY)])).await), (200, "key"));
        for _ in 0..4 {
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[wrong])).await), AUTH_REQUIRED);
        }
        advance(Duration::from_millis(500)).await;
        for headers in [&[wrong][..], &[wrong, c]] {
            let Err((s, code, details)) = x.admit(&[], &mut req("GET", "/api/tunnels", headers)).await else { panic!("допущен") };
            assert_eq!((s, code.as_str(), details), (429, "too_many_attempts", json!({"retryAfter": 30})));
        }
        // Блок — этому клиенту и только за неверный ключ.
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("authorization", KEY)])).await), (200, "key"));
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[c])).await), (200, "session"));
        let other = peer("192.168.1.6", "192.168.1.1");
        assert_eq!(brief(&x.admit_from(&other, &[], &mut req("GET", "/api/tunnels", &[wrong])).await), AUTH_REQUIRED);
    }

    // Отозванный ключ у скрипта на роутере входа снаружи не закрывает, с адреса роутера — закрывает; закрытому
    // отвечают одинаково. Мутации: считать и loopback; не считать всё, что с роутера; не спрашивать предел.
    #[tokio::test(start_paused = true)]
    async fn guard_wrong_key_from_loopback_is_not_a_failure() {
        let x = hx().await;
        let router = peer("192.168.1.1", "192.168.1.1");
        let ask = async |from: &Peer| brief(&x.admit_from(from, &[], &mut req("GET", "/api/tunnels", &[("authorization", "Bearer no")])).await).0;
        let own = ["127.0.0.1", "127.8.9.1", "[::1]", "[::ffff:127.0.0.1]"].map(|ip| peer(ip, ip));
        for from in &own {
            for _ in 0..5 {
                assert_eq!(ask(from).await, 401, "{from:?}");
            }
        }
        for want in [401, 401, 401, 401, 401, 429] {
            assert_eq!(ask(&router).await, want);
        }
        for from in &own {
            assert_eq!(ask(from).await, 429, "{from:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn guard_bearer_without_issued_key_rejected() {
        let x = hx().await;
        for v in ["Bearer x", "Bearer ", "Bearer"] {
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("authorization", v)])).await), AUTH_REQUIRED, "{v:?}");
        }
        assert!(!x.auth.key_matches("x") && !x.auth.key_matches(""));
        // Пустой ключ — тоже предъявленный: три прежних и эти два закрывают клиента.
        x.issue_key().await;
        for v in ["Bearer ", "Bearer"] {
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("authorization", v)])).await), AUTH_REQUIRED, "{v:?}");
        }
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("authorization", "Bearer ")])).await).0, 429);
        // Не ключ: другая схема и заголовок, стёртый прокси.
        for v in ["", "Basic YTpi", "BearerX abc"] {
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("authorization", v)])).await), AUTH_REQUIRED, "{v:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn guard_expired_cookie_is_session_expired() {
        let x = hx().await;
        let (token, _) = x.login();
        for c in ["awgm_session=nope", "awgm_session="] {
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("cookie", c)])).await), SESSION_EXPIRED, "{c}");
        }
        // Соседняя панель 2.x и похожие имена — не наша cookie.
        for c in [format!("awg_session={token}"), format!("xawgm_session={token}"), format!("awgm_sessionx={token}"), String::new()] {
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("cookie", &c)])).await), AUTH_REQUIRED, "{c}");
        }
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[])).await), AUTH_REQUIRED);
        // Cookie соседей по адресу бывают не ASCII, заголовков бывает два.
        let mut r = req("GET", "/api/tunnels", &[("cookie", "a=1")]);
        r.headers_mut().append("cookie", HeaderValue::from_bytes(format!("имя=ё;awgm_session={token}").as_bytes()).unwrap());
        assert_eq!(brief(&x.admit(&[], &mut r).await), (200, "session"));
    }

    #[tokio::test(start_paused = true)]
    async fn guard_guarded_request_slides_session() {
        let x = hx().await;
        let (token, cookie) = x.login();
        for _ in 0..3 {
            advance(HOUR - Duration::from_secs(1)).await;
            assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/tunnels", &[("cookie", &cookie)])).await), (200, "session"));
        }
        // Отклонённый запрос обращением не считается.
        advance(HOUR - Duration::from_secs(1)).await;
        assert_eq!(brief(&x.admit(&[], &mut req("POST", "/api/tunnels", &[("cookie", &cookie)])).await), FORBIDDEN);
        advance(Duration::from_secs(1)).await;
        assert_eq!(x.auth.sessions.peek(&token), None);
    }

    #[tokio::test(start_paused = true)]
    async fn guard_public_does_not_slide() {
        let x = hx().await;
        let (token, cookie) = x.login();
        advance(HOUR - Duration::from_secs(1)).await;
        let c = ("cookie", cookie.as_str());
        assert_eq!(brief(&x.admit(&["/api/m/mcp/rpc"], &mut req("GET", "/api/m/mcp/rpc", &[c])).await), (200, "public"));
        assert_eq!(brief(&x.admit(&[], &mut req("GET", "/api/auth/status", &[c])).await), (200, "open"));
        assert!(x.auth.sessions.peek(&token).is_some());
        advance(Duration::from_secs(1)).await;
        assert_eq!(x.auth.sessions.peek(&token), None);
    }

    #[tokio::test(start_paused = true)]
    async fn guard_login_and_logout_need_own_source() {
        let x = hx().await;
        for p in ["/api/auth/login", "/api/auth/logout"] {
            assert_eq!(brief(&x.admit(&[], &mut req("POST", p, &[OWN])).await), (200, "open"), "{p}");
            assert_eq!(brief(&x.admit(&[], &mut req("POST", p, &[FOREIGN])).await), FORBIDDEN, "{p}");
            assert_eq!(brief(&x.admit(&[], &mut req("POST", p, &[])).await), FORBIDDEN, "{p}");
        }
        // `Cookie` доходит: по ней выход и статус узнают сессию.
        let mut r = req("GET", "/api/auth/status", &[("cookie", "awgm_session=x")]);
        assert_eq!(brief(&x.admit(&[], &mut r).await), (200, "open"));
        assert_eq!(tokens(r.headers()).collect::<Vec<_>>(), ["x"]);
    }
}
