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
mod tests;
