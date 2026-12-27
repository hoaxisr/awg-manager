//! Вход (B10–B14): запрос, пришедший через KeenDNS, — по имени из `Host` и самому длинному началу пути на
//! цель модуля. Слушает loopback и только пока есть хоть один путь. Метод, путь, строка запроса и тело — без
//! изменений и без накопления; `Upgrade` — туннель. Сессия и ключ панели цели не уходят, поставить cookie
//! сессии цель не может. Заголовки о клиенте снимаются: их пишет он сам (R023), а своего адреса у ядра нет.
//! Срок один — на заголовки запроса.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use awgm_proto::events::ModuleState;
use awgm_proto::hop::strip;
use awgm_proto::name::ModuleName;
use awgm_proto::{HEADER_CORE_VERSION, HEADER_MODULE};
use axum::BoxError;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{AUTHORIZATION, COOKIE, HOST, HeaderMap, HeaderName, HeaderValue, SET_COOKIE, UPGRADE};
use axum::http::{Method, StatusCode, Version};
use axum::response::{IntoResponse, Response};
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpStream, UnixStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;

use crate::auth::session;
use crate::log;
use crate::module::Modules;
use crate::module::proxy::{Socket, Watched, keep_body, pumps, set_upgrade, upgrade_of};
use crate::sys::accept::{self, Acceptor};
use crate::sys::sync::lock;

/// Адрес входа: на него указывают записи `ip http proxy` (B11).
pub const ADDR: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 9009);
pub const MAX_CONNS: usize = 256;

const HEADERS_WAIT: Duration = Duration::from_secs(10);
/// Чтение hyper с каждой стороны, не больше; заголовки длиннее — 431 клиенту, 502 от цели. У цели —
/// наименьшее, что hyper принимает: память соединения считана.
const CLIENT_BUF: usize = 16 * 1024;
const TARGET_BUF: usize = 8 * 1024;

/// Чего цель не получает, кроме заголовков соединения.
const NOT_FOR_TARGET: &[&str] =
    &[HEADER_MODULE, HEADER_CORE_VERSION, "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-real-ip", "forwarded"];

/// Цель пути (B10).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dest {
    Unix(PathBuf),
    /// На `127.0.0.1`.
    Port(NonZeroU16),
}

impl fmt::Display for Dest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Dest::Unix(p) => write!(f, "сокет {}", p.display()),
            Dest::Port(n) => write!(f, "порт {n}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    /// `/` либо `/a/b`: с `/` в начале, без `/` в конце.
    pub prefix: String,
    pub owner: ModuleName,
    pub dest: Dest,
}

/// Полное имя (в нижнем регистре) → пути на нём.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table(pub BTreeMap<String, Vec<Hop>>);

impl Table {
    /// `host` — как в заголовке; `path` — сырые байты запроса: `%2f` — не граница сегмента.
    pub fn resolve(&self, host: &str, path: &str) -> Option<&Hop> {
        let name = match host.rsplit_once(':') {
            Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => host,
        };
        let covers = |h: &&Hop| h.prefix == "/" || path.strip_prefix(h.prefix.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        self.0.get(&name.to_ascii_lowercase())?.iter().filter(covers).max_by_key(|h| h.prefix.len())
    }

    fn hops(&self) -> impl Iterator<Item = &Hop> {
        self.0.values().flatten()
    }
}

#[derive(Clone)]
pub struct Ingress {
    x: Arc<Inner>,
}

struct Inner {
    addr: SocketAddr,
    table: watch::Sender<Arc<Table>>,
    live: Mutex<Option<Live>>,
    slots: Arc<Semaphore>,
    /// Место освободилось.
    freed: Notify,
    modules: Modules,
    /// Цели, об отказе которых уже сказано (B14).
    down: Mutex<BTreeSet<Dest>>,
}

/// Место одного принятого соединения, до его конца — и конца его туннеля.
struct Slot {
    x: Arc<Inner>,
    /// Конец — соединениям с целью.
    over: Arc<Notify>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.over.notify_waiters();
        self.x.freed.notify_one();
    }
}

/// Слушатель — здесь, а не у задачи: закрыть его и занять порт снова можно сразу, не дожидаясь её конца.
struct Live {
    listener: Acceptor,
    accept: JoinHandle<()>,
}

impl Ingress {
    /// Адрес не занимается до первого пути.
    pub fn new(addr: SocketAddr, max_conns: usize, modules: Modules) -> Ingress {
        let x = Inner { addr, table: watch::Sender::default(), live: Mutex::default(), slots: Arc::new(Semaphore::new(max_conns)), freed: Notify::new(), modules, down: Mutex::default() };
        Ingress { x: Arc::new(x) }
    }

    pub fn port(&self) -> u16 {
        self.x.addr.port()
    }

    /// `None` — вход не слушает.
    #[cfg(test)]
    pub fn local_addr(&self) -> Option<SocketAddr> {
        lock(&self.x.live).as_ref()?.listener.local_addr().ok()
    }

    /// Новая таблица. С первым путём адрес занимается, без путей — освобождается; принятые соединения доживают
    /// сами, но следующий запрос в них идёт уже по новой таблице. `Err` — адрес не занят, таблица прежняя.
    pub fn set(&self, table: Table) -> Result<(), String> {
        let mut live = lock(&self.x.live);
        if table.hops().next().is_none() {
            if let Some(l) = live.take() {
                l.accept.abort();
            }
        } else if live.is_none() {
            let listener = Acceptor::bind(self.x.addr).map_err(|e| format!("порт входа занят: {}: {e}", self.x.addr))?;
            *live = Some(Live { listener, accept: tokio::spawn(accept(self.x.clone())) });
        }
        lock(&self.x.down).retain(|d| table.hops().any(|h| h.dest == *d));
        self.x.table.send_replace(Arc::new(table));
        Ok(())
    }

    /// Новых соединений и путей нет; открытые кончаются вместе с процессом ядра.
    pub fn shutdown(self) {
        // Без путей адрес не занимается — отказать нечему.
        let _ = self.set(Table::default());
    }
}

async fn accept(x: Arc<Inner>) {
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(HEADERS_WAIT).max_buf_size(CLIENT_BUF);
    loop {
        let (s, _) = accept::next(&x.freed, |cx| x.poll_accept(cx)).await;
        let Ok(permit) = x.slots.clone().try_acquire_owned() else {
            refuse(s);
            continue;
        };
        let slot = Arc::new(Slot { x: x.clone(), over: Arc::default(), _permit: permit });
        let serve = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
            let answer = handle(slot.clone(), req.map(Body::new));
            async move { Ok::<_, Infallible>(answer.await) }
        });
        tokio::spawn(http.serve_connection(TokioIo::new(Watched::new(s)), serve).with_upgrades());
    }
}

/// Сверх предела: 503 сразу, ничего не ожидая. Буфер нового сокета пуст — запись не встанет.
fn refuse(s: TcpStream) {
    // Неблокирующий и дальше.
    let Ok(mut s) = s.into_std() else { return };
    let _ = s.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    // Закрытие с непрочитанным запросом — сброс: ответ мог бы не дойти.
    let _ = s.read(&mut [0; 4096]);
}

impl Inner {
    fn poll_accept(&self, cx: &mut Context<'_>) -> Poll<(std::net::TcpStream, SocketAddr)> {
        let live = lock(&self.live);
        // Слушатель закрыт — задача уже отменена.
        let Some(l) = &*live else { return Poll::Pending };
        l.listener.poll_accept(cx)
    }

    /// Строка — на смену «отвечает → не отвечает», без пути и заголовков клиента (B14). Причина бывает и не у цели:
    /// ядру не хватило дескрипторов.
    fn failed(&self, hop: &Hop, e: &BoxError) {
        if lock(&self.down).insert(hop.dest.clone()) {
            log::warn(format_args!("вход: запрос к цели модуля {} не удался ({}): {e}", hop.owner, hop.dest));
        }
    }
}

/// Имя из единственного `Host` у запроса обычной формы; `None` — такой запрос дальше не идёт: иначе цель поняла
/// бы его не так, как ядро.
fn host(req: &Request) -> Option<&str> {
    let (uri, path) = (req.uri(), req.uri().path());
    let usual = *req.method() != Method::CONNECT && uri.authority().is_none() && path.starts_with('/');
    let plain = !path.contains("//") && !path.contains('\\') && !path.split('/').any(|s| s == "." || s == "..");
    let mut hosts = req.headers().get_all(HOST).iter();
    match (hosts.next(), hosts.next()) {
        (Some(h), None) if usual && plain => h.to_str().ok(),
        _ => None,
    }
}

async fn handle(slot: Arc<Slot>, req: Request) -> Response {
    let x = slot.x.clone();
    let Some(host) = host(&req) else { return StatusCode::BAD_REQUEST.into_response() };
    let table = x.table.borrow().clone();
    let Some(hop) = table.resolve(host, req.uri().path()) else { return StatusCode::NOT_FOUND.into_response() };
    if x.modules.state(hop.owner.as_str()) != Some(ModuleState::Running) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let sent = match &hop.dest {
        Dest::Unix(p) => match UnixStream::connect(p).await {
            Ok(s) => send(s, slot, req).await,
            Err(e) => Err(e.into()),
        },
        Dest::Port(n) => match TcpStream::connect((Ipv4Addr::LOCALHOST, n.get())).await {
            Ok(s) => send(s, slot, req).await,
            Err(e) => Err(e.into()),
        },
    };
    match sent {
        Ok(r) => {
            lock(&x.down).remove(&hop.dest);
            r
        }
        // Тело оборвал клиент — цель ни при чём.
        Err(e) if e.downcast_ref::<hyper::Error>().is_some_and(hyper::Error::is_user) => StatusCode::BAD_REQUEST.into_response(),
        Err(e) => {
            x.failed(hop, &e);
            StatusCode::BAD_GATEWAY.into_response()
        }
    }
}

/// Запрос цели; `Err` — соединение оборвалось до заголовков ответа. Ответ 101 открывает туннель, и `slot`
/// держит он.
async fn send<S: Socket>(target: S, slot: Arc<Slot>, mut req: Request) -> Result<Response, BoxError> {
    let (mut tx, conn) = hyper::client::conn::http1::Builder::new().max_buf_size(TARGET_BUF).handshake(TokioIo::new(target)).await?;
    // Соединение кончается само: ответ прочитан до конца либо брошен. Но брошенное hyper сперва дописывает, а цель
    // может не читать: клиента оно не переживает.
    let over = slot.over.clone().notified_owned();
    tokio::spawn(async move {
        tokio::select! {
            _ = conn.with_upgrades() => {}
            () = over => {}
        }
    });
    // HTTP/2 внутри туннеля унёс бы запросы мимо выбора пути и снятия заголовков.
    let to = upgrade_of(&req).filter(|v| !v.as_bytes().split(|b| *b == b',').any(|p| p.trim_ascii().eq_ignore_ascii_case(b"h2c"))).cloned();
    let client = hyper::upgrade::on(&mut req);
    let (mut parts, body) = req.into_parts();
    let h = &mut parts.headers;
    strip(h, NOT_FOR_TARGET);
    keep_body(h, &body);
    rewrite(h, COOKIE, without_session);
    rewrite(h, AUTHORIZATION, |v| (!panel_key(v)).then(|| v.clone()));
    let asked = to.is_some();
    if let Some(to) = to {
        set_upgrade(h, to);
    }
    parts.version = Version::HTTP_11;
    let mut resp = tx.send_request(Request::from_parts(parts, body)).await?;
    let target = hyper::upgrade::on(&mut resp);
    let mut resp = resp.map(Body::new);
    let to = resp.headers().get(UPGRADE).cloned();
    strip(resp.headers_mut(), &[]);
    rewrite(resp.headers_mut(), SET_COOKIE, |v| (!sets_session(v)).then(|| v.clone()));
    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let Some(to) = to.filter(|_| asked) else { return Err("смена протокола, о которой не просили".into()) };
        set_upgrade(resp.headers_mut(), to);
        // Соединение клиента отдаётся после отправки 101. Не отдано (клиент ушёл) — соединение с целью
        // закрывается.
        tokio::spawn(async move {
            let (Ok(c), Ok(t)) = (client.await, target.await) else { return };
            if let (Ok(c), Ok(t)) = (c.downcast::<TokioIo<Watched>>(), t.downcast::<TokioIo<S>>()) {
                pumps((c.io.into_inner().into_inner(), c.read_buf), (t.io.into_inner(), t.read_buf), |_| ()).await;
            }
            drop(slot);
        });
    }
    Ok(resp)
}

/// Каждое значение `name` — через `f`; `None` — значение снимается.
fn rewrite(h: &mut HeaderMap, name: HeaderName, f: impl Fn(&HeaderValue) -> Option<HeaderValue>) {
    let kept: Vec<HeaderValue> = h.get_all(&name).iter().filter_map(f).collect();
    h.remove(&name);
    for v in kept {
        h.append(name.clone(), v);
    }
}

/// `Cookie` без пар с именем сессии панели, остальные — байт в байт. По байтам: cookie бывают и не ASCII.
fn without_session(v: &HeaderValue) -> Option<HeaderValue> {
    let kept: Vec<&[u8]> = v.as_bytes().split(|b| *b == b';').filter(|p| !is_session(p)).collect();
    HeaderValue::from_bytes(kept.join(&b';').trim_ascii_start()).ok().filter(|v| !v.is_empty())
}

fn sets_session(v: &HeaderValue) -> bool {
    v.as_bytes().split(|b| *b == b';').next().is_some_and(is_session)
}

/// Имя пары — сессии панели. `=` в начале не в счёт: `=awgm_session=x` браузер хранит без имени, а шлёт как
/// `awgm_session=x`.
fn is_session(pair: &[u8]) -> bool {
    let from = pair.iter().position(|b| !matches!(b, b'=' | b' ' | b'\t')).unwrap_or(pair.len());
    pair[from..].split(|b| *b == b'=').next().is_some_and(|name| name.trim_ascii_end() == session::COOKIE.as_bytes())
}

/// `Bearer` с ключом API панели; прочие удостоверения — цели.
fn panel_key(v: &HeaderValue) -> bool {
    let v = v.as_bytes().trim_ascii_start();
    v.split_at_checked(6).is_some_and(|(scheme, key)| scheme.eq_ignore_ascii_case(b"bearer") && key.trim_ascii_start().starts_with(b"awgk_"))
}

#[cfg(test)]
mod tests;
