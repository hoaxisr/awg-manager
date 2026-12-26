//! Вход (B10–B14): запрос, пришедший через KeenDNS, — по имени из `Host` и самому длинному началу пути на
//! цель модуля. Слушает loopback и только пока есть хоть один путь. Метод, путь, строка запроса и тело — без
//! изменений и без накопления; `Upgrade` — туннель. Сессия и ключ панели цели не уходят, поставить cookie
//! сессии цель не может. Заголовки о клиенте снимаются: их пишет он сам (R023), а своего адреса у ядра нет.
//! Срок один — на заголовки запроса.
// Зовёт реестр публикаций — следующая задача плана.
#![cfg_attr(not(test), expect(dead_code))]

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::future::poll_fn;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use awgm_proto::events::ModuleState;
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
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::net::{TcpStream, UnixStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;

use crate::auth::session;
use crate::log;
use crate::module::Modules;
use crate::module::proxy::{Socket, Watched, keep_body, keepalive, pumps, set_upgrade, strip, upgrade_of};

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
    listener: AsyncFd<TcpListener>,
    accept: JoinHandle<()>,
}

/// Замок не держится через `await`; отравление — паника в коротком участке, данные годны.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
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
    pub fn local_addr(&self) -> Option<SocketAddr> {
        lock(&self.x.live).as_ref()?.listener.get_ref().local_addr().ok()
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
            let listener = listen(self.x.addr).map_err(|e| format!("порт входа занят: {}: {e}", self.x.addr))?;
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

fn listen(addr: SocketAddr) -> io::Result<AsyncFd<TcpListener>> {
    let l = TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    keepalive(&l)?;
    // SAFETY: слушатель отдан AsyncFd во владение и наружу — только по ссылке: дескриптор не закрывается и не
    // подменяется, пока жив AsyncFd, а `as_raw_fd` всегда возвращает его же.
    Ok(unsafe { AsyncFd::register_with_interest(l, Interest::READABLE) }?)
}

async fn accept(x: Arc<Inner>) {
    let mut http = hyper::server::conn::http1::Builder::new();
    http.timer(TokioTimer::new()).header_read_timeout(HEADERS_WAIT).max_buf_size(CLIENT_BUF);
    loop {
        let s = tokio::select! {
            s = poll_fn(|cx| x.poll_accept(cx)) => s,
            // Соединение кончилось — и дескриптор свободен.
            () = x.freed.notified() => continue,
        };
        let Ok(permit) = x.slots.clone().try_acquire_owned() else {
            refuse(s);
            continue;
        };
        let Ok(s) = s.set_nonblocking(true).and_then(|()| TcpStream::from_std(s)) else { continue };
        let slot = Arc::new(Slot { x: x.clone(), over: Arc::default(), _permit: permit });
        let serve = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
            let answer = handle(slot.clone(), req.map(Body::new));
            async move { Ok::<_, Infallible>(answer.await) }
        });
        tokio::spawn(http.serve_connection(TokioIo::new(Watched::new(s)), serve).with_upgrades());
    }
}

/// Сверх предела: 503 сразу, ничего не ожидая. Буфер нового сокета пуст — запись не встанет.
fn refuse(mut s: std::net::TcpStream) {
    let _ = s.set_nonblocking(true);
    let _ = s.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    // Закрытие с непрочитанным запросом — сброс: ответ мог бы не дойти.
    let _ = s.read(&mut [0; 4096]);
}

impl Inner {
    fn poll_accept(&self, cx: &mut Context<'_>) -> Poll<std::net::TcpStream> {
        let live = lock(&self.live);
        // Слушатель закрыт — задача уже отменена.
        let Some(l) = &*live else { return Poll::Pending };
        loop {
            // Проба — на каждое пробуждение: ждать может и соединение, на которое не хватило дескрипторов или
            // памяти. Повтор ему — со следующим соединением или с концом принятого, а не сразу по кругу; остаток —
            // освободилось не у входа: об этом не узнать.
            if let Ok((s, _)) = l.listener.get_ref().accept() {
                return Poll::Ready(s);
            }
            // Отказ — только без рантайма.
            let Ok(mut on) = ready!(l.listener.poll_read_ready(cx)) else { return Poll::Pending };
            on.clear_ready();
        }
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
mod tests {
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
    use tokio::net::UnixListener;
    use tokio::task::yield_now;

    use super::*;
    use crate::bus::Bus;
    use crate::module::proxy::tests::{abandoned, ends, has, head, keepalive_of, pass, reads, soon, stuck};
    use crate::module::{Boot, Paths, Registry, test_module};
    use crate::testutil::TmpDir;

    const NAME: &str = "cloud.h.keenetic.pro";

    /// Вход и модули-скрипты: `app` — `running`, `slow` — `starting`.
    struct In {
        d: TmpDir,
        m: Modules,
        x: Ingress,
    }

    async fn ingress(addr: &str, max: usize) -> In {
        let d = TmpDir::new("ingress");
        let mods = ["app", "slow"].map(|n| test_module(&d, n, "exec sleep 1000")).to_vec();
        let paths = Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") };
        let m = crate::module::spawn(Registry::of(mods), paths, Bus::new("test".into()), None, Boot::Run);
        m.ready(&"app".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        assert_eq!((m.state("app"), m.state("slow")), (Some(ModuleState::Running), Some(ModuleState::Starting)));
        let x = Ingress::new(addr.parse().unwrap(), max, m.clone());
        In { d, m, x }
    }

    fn hop(prefix: &str, owner: &str, dest: &Dest) -> Hop {
        Hop { prefix: prefix.into(), owner: owner.parse().unwrap(), dest: dest.clone() }
    }

    fn on_name(hops: Vec<Hop>) -> Table {
        Table([(NAME.to_owned(), hops)].into())
    }

    /// Вход с одним путём `/` на сокет, который слушает тест.
    async fn single(max: usize) -> (In, UnixListener) {
        let i = ingress("127.0.0.1:0", max).await;
        let p = i.d.join("t.sock");
        let l = UnixListener::bind(&p).unwrap();
        i.x.set(on_name(vec![hop("/", "app", &Dest::Unix(p))])).unwrap();
        (i, l)
    }

    /// Цель, отвечающая `tag`, и счёт её соединений.
    fn target(i: &In, tag: &str) -> (Dest, Arc<Mutex<usize>>) {
        let (p, tag, n) = (i.d.join(format!("{tag}.sock")), tag.to_owned(), Arc::new(Mutex::new(0)));
        let (l, seen) = (UnixListener::bind(&p).unwrap(), n.clone());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                *seen.lock().unwrap() += 1;
                answer(&mut s, &tag).await;
            }
        });
        (Dest::Unix(p), n)
    }

    async fn answer(s: &mut (impl AsyncRead + AsyncWrite + Unpin), body: &str) -> Vec<String> {
        let h = head(s).await;
        s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        h
    }

    impl In {
        async fn write(&self, raw: impl AsRef<[u8]>) -> TcpStream {
            let mut c = TcpStream::connect(self.x.local_addr().unwrap()).await.unwrap();
            c.write_all(raw.as_ref()).await.unwrap();
            c
        }

        /// Код и тело; `rest` — строки запроса после `Connection`.
        async fn raw(&self, line: &str, rest: &str) -> (u16, String) {
            let mut c = self.write(format!("{line}\r\nConnection: close\r\n{rest}\r\n")).await;
            let mut b = String::new();
            soon(c.read_to_string(&mut b)).await.unwrap();
            let (h, body) = b.split_once("\r\n\r\n").expect("нет ответа");
            (h.split(' ').nth(1).unwrap().parse().unwrap(), body.to_owned())
        }

        async fn get(&self, host: &str, path: &str) -> (u16, String) {
            self.raw(&format!("GET {path} HTTP/1.1"), &format!("Host: {host}\r\n")).await
        }

        async fn fin(self) {
            self.x.shutdown();
            self.m.shutdown().await;
        }
    }

    fn refused(code: u16) -> (u16, String) {
        (code, String::new())
    }

    // B12. Мутации: `starts_with` без границы сегмента; первое совпадение вместо самого длинного; не отрезать
    // порт; не приводить регистр; имя из `X-Forwarded-Host` → красный.
    #[tokio::test]
    async fn ingress_routes_by_host_and_longest_prefix() {
        let i = ingress("127.0.0.1:0", MAX_CONNS).await;
        let ((a, _), (b, _)) = (target(&i, "a"), target(&i, "b"));
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = Dest::Port(NonZeroU16::new(tcp.local_addr().unwrap().port()).unwrap());
        tokio::spawn(async move {
            loop {
                answer(&mut tcp.accept().await.unwrap().0, "порт").await;
            }
        });
        let mut t = on_name(vec![hop("/a", "app", &a), hop("/a/b", "app", &b)]);
        t.0.insert("root.h.keenetic.pro".into(), vec![hop("/a/b", "app", &b), hop("/", "app", &port), hop("/a", "app", &a)]);
        i.x.set(t).unwrap();
        for (host, path, want) in [
            (NAME, "/a/b/c", "b"),
            (NAME, "/a/b", "b"),
            (NAME, "/a/b/", "b"),
            (NAME, "/a/bc", "a"),
            (NAME, "/a", "a"),
            (NAME, "/a?x=/a/b", "a"),
            (NAME, "/a%2fb", ""),
            (NAME, "/ab", ""),
            (NAME, "/", ""),
            (&format!("{NAME}:443"), "/a", "a"),
            ("Cloud.H.Keenetic.PRO", "/a", "a"),
            ("root.h.keenetic.pro", "/", "порт"),
            ("root.h.keenetic.pro", "/ab", "порт"),
            ("root.h.keenetic.pro", "/a/b", "b"),
            ("h.keenetic.pro", "/a", ""),
            (&format!("x.{NAME}"), "/a", ""),
            (&format!("{NAME}:x"), "/a", ""),
            ("", "/a", ""),
        ] {
            let want = if want.is_empty() { refused(404) } else { (200, want.to_owned()) };
            assert_eq!(i.get(host, path).await, want, "{host} {path}");
        }
        let forwarded = i.raw("GET /a HTTP/1.1", &format!("Host: x\r\nX-Forwarded-Host: {NAME}\r\n")).await;
        assert_eq!(forwarded, refused(404));
        i.fin().await;
    }

    // Мутации: декодировать путь; `Host` цели; защиты origin панели в ответе → красный.
    #[tokio::test]
    async fn ingress_forwards_bytes_unchanged() {
        let (i, l) = single(MAX_CONNS).await;
        let body = b"\x00\xff\r\n\r\ntail";
        let req = format!("PATCH /a/%2E%2e/x%2Fy?q=%20 HTTP/1.1\r\nHost: Cloud.h.keenetic.pro:443\r\nX-Custom: 1\r\nContent-Length: {}\r\n\r\n", body.len());
        let mut c = i.write([req.as_bytes(), body].concat()).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        let h = head(&mut t).await;
        assert_eq!(h[0], "PATCH /a/%2E%2e/x%2Fy?q=%20 HTTP/1.1");
        for l in ["host: Cloud.h.keenetic.pro:443", "x-custom: 1", &format!("content-length: {}", body.len())] {
            assert!(has(&h, l), "{l}: {h:?}");
        }
        reads(&mut t, body).await;
        t.write_all(b"HTTP/1.1 207 X\r\nX-Mod: 1\r\nAccess-Control-Allow-Origin: *\r\nConnection: x-hop\r\nX-Hop: 1\r\nContent-Length: 2\r\n\r\n\xfe\x00").await.unwrap();
        let h = head(&mut c).await;
        assert!(h[0].starts_with("HTTP/1.1 207 "), "{h:?}");
        for l in ["x-mod: 1", "access-control-allow-origin: *", "content-length: 2"] {
            assert!(has(&h, l), "{l}: {h:?}");
        }
        for gone in ["x-hop", "connection", "content-security-policy", "x-content-type-options"] {
            assert!(!h.iter().any(|l| l.starts_with(gone)), "{gone}: {h:?}");
        }
        reads(&mut c, b"\xfe\x00").await;
        i.fin().await;
    }

    // Мутация: снять любую из проверок → запрос у цели, красный.
    #[tokio::test]
    async fn ingress_refuses_dot_segments() {
        let i = ingress("127.0.0.1:0", MAX_CONNS).await;
        let (a, seen) = target(&i, "a");
        i.x.set(on_name(vec![hop("/", "app", &a)])).unwrap();
        for path in ["/a/../b", "/a/./b", "/a//b", "/a\\b", "/..", "/.", "/a/..", "//a", "/a//", "/a/..?x"] {
            assert_eq!(i.get(NAME, path).await, refused(400), "{path}");
        }
        assert_eq!(*seen.lock().unwrap(), 0);
        for path in ["/a/..b", "/a/...", "/a/%2e%2e/b", "/a%5Cb", "/a/", "/a?x=/../y//z\\"] {
            assert_eq!(i.get(NAME, path).await, (200, "a".to_owned()), "{path}");
        }
        i.fin().await;
    }

    // Мутации: первый `Host` из двух; без `Host` — 404; `CONNECT` и полный адрес — как обычный путь → красный.
    #[tokio::test]
    async fn ingress_refuses_ambiguous_requests() {
        let i = ingress("127.0.0.1:0", MAX_CONNS).await;
        let (a, seen) = target(&i, "a");
        i.x.set(on_name(vec![hop("/", "app", &a)])).unwrap();
        let host = format!("Host: {NAME}\r\n");
        for (line, rest) in [
            ("GET / HTTP/1.1", ""),
            ("GET / HTTP/1.1", &format!("{host}{host}")),
            ("GET / HTTP/1.1", &format!("{host}Host: x\r\n")),
            ("GET / HTTP/1.1", "Host: \u{e9}\r\n"),
            (&format!("GET http://{NAME}/ HTTP/1.1"), &host),
            (&format!("CONNECT {NAME}:443 HTTP/1.1"), &host),
            ("CONNECT / HTTP/1.1", &host),
            ("OPTIONS * HTTP/1.1", &host),
        ] {
            assert_eq!(i.raw(line, rest).await, refused(400), "{line} {rest}");
        }
        assert_eq!(*seen.lock().unwrap(), 0);
        i.fin().await;
    }

    // B13. Мутация: не смотреть состояние модуля → запрос у цели `slow`, красный.
    #[tokio::test]
    async fn ingress_status_404_503_502() {
        let i = ingress("127.0.0.1:0", MAX_CONNS).await;
        let (slow, seen) = target(&i, "slow");
        let mute = i.d.join("mute.sock");
        let l = UnixListener::bind(&mute).unwrap();
        tokio::spawn(async move {
            loop {
                head(&mut l.accept().await.unwrap().0).await;
            }
        });
        // Занят, но не слушает: отпущенный порт взял бы параллельный тест.
        let deaf = tokio::net::TcpSocket::new_v4().unwrap();
        deaf.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let deaf_port = deaf.local_addr().unwrap().port();
        i.x.set(on_name(vec![
            hop("/slow", "slow", &slow),
            hop("/none", "none", &slow),
            hop("/mute", "app", &Dest::Unix(mute)),
            hop("/gone", "app", &Dest::Unix(i.d.join("gone.sock"))),
            hop("/port", "app", &Dest::Port(NonZeroU16::new(deaf_port).unwrap())),
        ]))
        .unwrap();
        for (host, path, code) in [("x", "/slow", 404), (NAME, "/x", 404), (NAME, "/slow", 503), (NAME, "/none", 503), (NAME, "/mute", 502), (NAME, "/gone", 502), (NAME, "/port", 502)] {
            assert_eq!(i.get(host, path).await, refused(code), "{host} {path}");
        }
        assert_eq!(*seen.lock().unwrap(), 0);
        i.fin().await;
    }

    // Мутации: `Cookie` целиком — снять или отдать; снять любой `Authorization`; не снимать ключ; не снимать
    // заголовки о клиенте; смотреть только первое значение; снимать `Host`, названный в `Connection` → красный.
    #[tokio::test]
    async fn ingress_strips_panel_credentials_and_forwarded() {
        let (i, l) = single(MAX_CONNS).await;
        let ask = async |rest: &str| {
            let mut c = i.write(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n{rest}\r\n")).await;
            let (mut t, _) = soon(l.accept()).await.unwrap();
            let h = answer(&mut t, "").await;
            assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
            h
        };
        let h = ask(
            "Cookie: a=1; awgm_session=S; b=2\r\nCookie: awgm_session=S\r\nAuthorization: Basic x\r\nAwgm-Module: app\r\nAwgm-Core-Version: 9\r\n\
             X-Forwarded-For: 1.1.1.1\r\nX-Forwarded-Host: x\r\nX-Forwarded-Proto: http\r\nX-Real-IP: 1.1.1.1\r\nForwarded: for=1.1.1.1\r\n\
             Connection: keep-alive, X-Hop\r\nX-Hop: 1\r\nX-Custom: 1\r\n",
        )
        .await;
        let mut got: Vec<&str> = h[1..].iter().map(String::as_str).filter(|l| !l.is_empty()).collect();
        got.sort();
        assert_eq!(got, ["authorization: Basic x", "cookie: a=1; b=2", &format!("host: {NAME}"), "x-custom: 1"]);

        let h = ask("Connection: Host\r\n").await;
        assert!(has(&h, &format!("host: {NAME}")), "{h:?}");

        for (sent, want) in [
            ("awgm_session=S; b=2", Some("b=2")),
            ("a=1;awgm_session=S", Some("a=1")),
            ("a=\"x; y\"; xawgm_session=1; awgm_session2=2", Some("a=\"x; y\"; xawgm_session=1; awgm_session2=2")),
            ("awgm_session=S; awgm_session =T; =awgm_session=U;", None),
        ] {
            let h = ask(&format!("Cookie: {sent}\r\n")).await;
            assert_eq!(h.iter().find_map(|l| l.strip_prefix("cookie: ")), want, "{sent}");
        }
        for (sent, kept) in [("Bearer awgk_1", false), ("bearer  awgk_1", false), ("Bearer other", true), ("Basic awgk_1", true), ("Bear", true)] {
            let h = ask(&format!("Authorization: {sent}\r\n")).await;
            assert_eq!(has(&h, &format!("authorization: {sent}")), kept, "{sent}: {h:?}");
        }
        let h = ask("Authorization: Basic x\r\nAuthorization: Bearer awgk_1\r\n").await;
        assert!(has(&h, "authorization: Basic x") && !h.iter().any(|l| l.contains("awgk_")), "{h:?}");
        i.fin().await;
    }

    // Мутации: пропускать все; снимать все → красный.
    #[tokio::test]
    async fn ingress_response_cannot_set_panel_cookie() {
        let (i, l) = single(MAX_CONNS).await;
        let mut c = i.write(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n")).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        head(&mut t).await;
        let resp = "HTTP/1.1 200 OK\r\nSet-Cookie: awgm_session=evil; Domain=h.keenetic.pro\r\nSet-Cookie: sid=awgm_session; Path=/\r\n\
                    Set-Cookie: =awgm_session=evil\r\nSet-Cookie:  awgm_session = evil\r\nContent-Length: 0\r\n\r\n";
        t.write_all(resp.as_bytes()).await.unwrap();
        let h = head(&mut c).await;
        assert_eq!(h.iter().filter(|l| l.starts_with("set-cookie")).collect::<Vec<_>>(), ["set-cookie: sid=awgm_session; Path=/"]);
        i.fin().await;
    }

    // B13. Мутации: собрать целиком тело запроса; тело ответа → эха первого куска нет, красный.
    #[tokio::test]
    async fn ingress_streams_both_ways_before_end() {
        let (i, l) = single(MAX_CONNS).await;
        let mut c = i.write(format!("POST /up HTTP/1.1\r\nHost: {NAME}\r\nTransfer-Encoding: chunked\r\n\r\n3\r\none\r\n")).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        head(&mut t).await;
        reads(&mut t, "3\r\none\r\n").await;
        t.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\none\r\n").await.unwrap();
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
        reads(&mut c, "3\r\none\r\n").await;
        for s in ["4\r\nnext\r\n", "0\r\n\r\n"] {
            c.write_all(s.as_bytes()).await.unwrap();
            reads(&mut t, s).await;
            t.write_all(s.as_bytes()).await.unwrap();
            reads(&mut c, s).await;
        }
        i.fin().await;
    }

    // Мутация: не ставить `Transfer-Encoding` → тела у цели нет, красный.
    #[tokio::test]
    async fn ingress_forwards_chunked_body_of_get() {
        let (i, l) = single(MAX_CONNS).await;
        for method in ["GET", "HEAD"] {
            let body = "3\r\none\r\n0\r\n\r\n";
            let _c = i.write(format!("{method} / HTTP/1.1\r\nHost: {NAME}\r\nTransfer-Encoding: chunked\r\n\r\n{body}")).await;
            let (mut t, _) = soon(l.accept()).await.unwrap();
            let h = head(&mut t).await;
            assert!(has(&h, "transfer-encoding: chunked"), "{method}: {h:?}");
            reads(&mut t, body).await;
        }
        i.fin().await;
    }

    // Мутации: `CLIENT_BUF`, `TARGET_BUF` — вдвое меньше; вдвое больше → красный.
    #[tokio::test]
    async fn ingress_bounds_headers_of_both_sides() {
        let (i, l) = single(MAX_CONNS).await;
        let long = |kib: usize| format!("X-Long: {}\r\n", "x".repeat(kib * 1024));
        for (client, target, want) in [(15, 7, "200 OK"), (17, 0, "431 Request Header Fields Too Large"), (0, 9, "502 Bad Gateway")] {
            let mut c = i.write(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n{}\r\n", long(client))).await;
            if client < 16 {
                let (mut t, _) = soon(l.accept()).await.unwrap();
                head(&mut t).await;
                t.write_all(format!("HTTP/1.1 200 OK\r\n{}Content-Length: 0\r\n\r\n", long(target)).as_bytes()).await.unwrap();
            }
            assert_eq!(head(&mut c).await[0], format!("HTTP/1.1 {want}"));
        }
        i.fin().await;
    }

    fn handshake(method: &str) -> String {
        format!("{method} /ws HTTP/1.1\r\nHost: {NAME}\r\nConnection: keep-alive, Upgrade\r\nUpgrade: X-Test/1\r\n\r\n")
    }

    /// Открытый туннель; байты, пришедшие вместе с рукопожатием, не потеряны.
    async fn opened(c: &mut TcpStream, t: &mut (impl AsyncRead + AsyncWrite + Unpin)) {
        c.write_all(b"early").await.unwrap();
        let h = head(t).await;
        assert!(has(&h, "connection: upgrade") && has(&h, "upgrade: X-Test/1"), "{h:?}");
        t.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: X-Test/1b\r\n\r\nfirst").await.unwrap();
        let h = head(c).await;
        assert_eq!(h[0], "HTTP/1.1 101 Switching Protocols");
        assert!(has(&h, "connection: upgrade") && has(&h, "upgrade: X-Test/1b"), "{h:?}");
        reads(t, "early").await;
        reads(c, "first").await;
    }

    // Мутации: только `websocket`; не вернуть `Upgrade` цели; клиенту; 101 при любом ответе цели; чужое 101 —
    // клиенту → красный.
    #[tokio::test]
    async fn ingress_upgrade_tunnels_any_protocol() {
        let (i, l) = single(MAX_CONNS).await;
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = Dest::Port(NonZeroU16::new(tcp.local_addr().unwrap().port()).unwrap());

        let mut c = i.write(handshake("GET")).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        opened(&mut c, &mut t).await;
        c.write_all(b"\x00in").await.unwrap();
        reads(&mut t, b"\x00in").await;
        t.write_all(b"last").await.unwrap();
        drop(t);
        reads(&mut c, "last").await;
        ends(&mut c).await;

        // Не 101 — обычный ответ; тот же `Upgrade` не на `GET` — обычный запрос.
        for (method, asked) in [("GET", true), ("POST", false)] {
            let mut c = i.write(handshake(method)).await;
            let (mut t, _) = soon(l.accept()).await.unwrap();
            assert_eq!(has(&head(&mut t).await, "upgrade: X-Test/1"), asked, "{method}");
            t.write_all(b"HTTP/1.1 426 X\r\nContent-Length: 2\r\n\r\nno").await.unwrap();
            let h = head(&mut c).await;
            assert!(h[0].starts_with("HTTP/1.1 426 "), "{h:?}");
            reads(&mut c, "no").await;
        }
        let mut c = i.write(handshake("POST")).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        head(&mut t).await;
        t.write_all(b"HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: X-Test/1\r\n\r\n").await.unwrap();
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 502 Bad Gateway");

        // HTTP/2 — не туннель: запрос идёт без `Upgrade`, 101 на него — отказ.
        for to in ["h2c", "X-Test/1, H2C"] {
            let mut c = i.write(handshake("GET").replace("X-Test/1", to)).await;
            let (mut t, _) = soon(l.accept()).await.unwrap();
            let h = head(&mut t).await;
            assert!(!h.iter().any(|l| l.to_ascii_lowercase().starts_with("upgrade:")), "{h:?}");
            t.write_all(b"HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: h2c\r\n\r\n").await.unwrap();
            assert_eq!(head(&mut c).await[0], "HTTP/1.1 502 Bad Gateway");
        }

        // И по TCP; уходит клиент.
        i.x.set(on_name(vec![hop("/", "app", &port)])).unwrap();
        let mut c = i.write(handshake("GET")).await;
        let (mut t, _) = soon(tcp.accept()).await.unwrap();
        opened(&mut c, &mut t).await;
        drop(c);
        ends(&mut t).await;
        i.fin().await;
    }

    // Мутации: снять срок; срок и на тело (`timeout` вокруг соединения) → красный.
    #[tokio::test]
    async fn ingress_header_deadline_closes_slow_client() {
        let (i, l) = single(MAX_CONNS).await;
        let mut slow = i.write("GET / HTTP/1.1\r\nHo").await;
        let mut c = i.write(format!("POST / HTTP/1.1\r\nHost: {NAME}\r\nContent-Length: 2\r\n\r\na")).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        head(&mut t).await;
        reads(&mut t, "a").await;
        // Вход прочёл начало заголовков: срок пошёл.
        for _ in 0..100 {
            yield_now().await;
        }
        pass(HEADERS_WAIT / 2).await;
        // Байты срок не продлевают.
        slow.write_all(b"st: ").await.unwrap();
        stuck(&mut Box::pin(ends(&mut slow))).await;
        pass(HEADERS_WAIT / 2).await;
        ends(&mut slow).await;

        pass(Duration::from_secs(3600)).await;
        c.write_all(b"b").await.unwrap();
        reads(&mut t, "b").await;
        t.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nx").await.unwrap();
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
        reads(&mut c, "x").await;
        pass(Duration::from_secs(3600)).await;
        t.write_all(b"y").await.unwrap();
        reads(&mut c, "y").await;
        i.fin().await;
    }

    // Простой между запросами — тот же срок, отсчёт с конца ответа. Мутация: снять срок → красный.
    #[tokio::test]
    async fn ingress_idle_keep_alive_ends_by_deadline() {
        let (i, l) = single(MAX_CONNS).await;
        let mut c = i.write("").await;
        for _ in 0..2 {
            c.write_all(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n").as_bytes()).await.unwrap();
            answer(&mut soon(l.accept()).await.unwrap().0, "").await;
            assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
            stuck(&mut Box::pin(ends(&mut c))).await;
            pass(HEADERS_WAIT / 2).await;
            stuck(&mut Box::pin(ends(&mut c))).await;
        }
        pass(HEADERS_WAIT / 2).await;
        ends(&mut c).await;
        i.fin().await;
    }

    // Мутации: без предела; разрешение не возвращается; туннель разрешения не держит; закрыть с непрочитанным
    // запросом (сброс вместо конца) → красный.
    #[tokio::test]
    async fn ingress_connection_limit_answers_503() {
        let (i, l) = single(2).await;
        let mut first = i.write(handshake("GET")).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        opened(&mut first, &mut t).await;
        let mut second = i.write(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n")).await;
        answer(&mut soon(l.accept()).await.unwrap().0, "").await;
        assert_eq!(head(&mut second).await[0], "HTTP/1.1 200 OK");

        for req in ["", &format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n")] {
            // Без передышки входу: запрос — в сокете раньше, чем его примут.
            let mut third = std::net::TcpStream::connect(i.x.local_addr().unwrap()).unwrap();
            third.write_all(req.as_bytes()).unwrap();
            third.set_nonblocking(true).unwrap();
            let mut third = TcpStream::from_std(third).unwrap();
            assert_eq!(head(&mut third).await[0], "HTTP/1.1 503 Service Unavailable");
            ends(&mut third).await;
        }
        drop(t);
        ends(&mut first).await;
        let mut next = i.write(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n")).await;
        answer(&mut soon(l.accept()).await.unwrap().0, "").await;
        assert_eq!(head(&mut next).await[0], "HTTP/1.1 200 OK");
        i.fin().await;
    }

    // Мутация: не ставить → красный.
    #[tokio::test]
    async fn ingress_clients_are_checked_by_keepalive() {
        let (i, _l) = single(MAX_CONNS).await;
        let _c = std::net::TcpStream::connect(i.x.local_addr().unwrap()).unwrap();
        // Приём ещё не шёл: поток у теста.
        let s = poll_fn(|cx| i.x.x.poll_accept(cx)).await;
        assert_eq!(keepalive_of(&s), [1, 60, 10, 3]);
        i.fin().await;
    }

    // Предел — 1: разрешение ушедшего нужно следующему. Мутации: hyper — сам сокет; наблюдатель остаётся после 101
    // (туннели — красные) → красный.
    #[tokio::test]
    async fn ingress_client_gone_with_unread_frees_its_slot() {
        let (i, l) = single(1).await;
        abandoned(i.x.local_addr().unwrap(), &l, "/", &format!("Host: {NAME}\r\n")).await;
        let mut c = i.write(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n")).await;
        answer(&mut soon(l.accept()).await.unwrap().0, "").await;
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
        i.fin().await;
    }

    /// Копию слушателя держит процесс, который параллельный тест сейчас запускает, — до своего `exec`. Ожидание
    /// занимает поток: задачи входа за это время не идут. Попыток меньше, чем мест в очереди `listen`.
    fn by_itself(mut ok: impl FnMut() -> bool) {
        assert!((0..100).any(|_| ok() || { std::thread::sleep(Duration::from_millis(50)); false }));
    }

    // B11. Адрес — не 127.0.0.1: освобождённый порт не займёт параллельный тест. Мутации: слушать всегда;
    // закрывать слушатель вместе с задачей приёма → красный.
    #[tokio::test]
    async fn ingress_listens_only_with_routes() {
        let busy = TcpListener::bind("127.9.0.9:0").unwrap();
        let addr = busy.local_addr().unwrap();
        let i = ingress(&addr.to_string(), MAX_CONNS).await;
        let (a, _) = target(&i, "a");
        let routes = || on_name(vec![hop("/", "app", &a)]);
        let closed = || by_itself(|| std::net::TcpStream::connect(addr).is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused));
        assert!(i.x.set(routes()).unwrap_err().starts_with("порт входа занят: "));
        assert_eq!((i.x.port(), i.x.local_addr()), (addr.port(), None));
        drop(busy);
        closed();
        i.x.set(Table([(NAME.to_owned(), Vec::new())].into())).unwrap();
        closed();

        by_itself(|| i.x.set(routes()).is_ok());
        assert_eq!((ADDR.to_string().as_str(), i.x.local_addr()), ("127.0.0.1:9009", Some(addr)));
        let mut c = i.write(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n")).await;
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
        reads(&mut c, "a").await;
        i.x.set(Table::default()).unwrap();
        closed();
        assert_eq!(i.x.local_addr(), None);
        // Принятое живо, но пути в нём уже нет.
        c.write_all(format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n").as_bytes()).await.unwrap();
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 404 Not Found");

        for _ in 0..2 {
            i.x.set(Table::default()).unwrap();
            by_itself(|| i.x.set(routes()).is_ok());
            assert_eq!(i.get(NAME, "/").await, (200, "a".to_owned()));
        }
        i.x.clone().shutdown();
        closed();
        i.fin().await;
    }

    // Дескрипторы кончились, когда пришёл следующий. Свой процесс: параллельным тестам они нужны. Мутация: не
    // будить приём концом соединения → красный.
    #[tokio::test]
    async fn ingress_accepts_waiting_client_when_a_connection_ends() {
        const CHILD: &str = "AWGM_INGRESS_TEST_DESCRIPTORS";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new("sh")
                .args(["-c", "ulimit -n 64; exec \"$0\" --exact ingress::tests::ingress_accepts_waiting_client_when_a_connection_ends"])
                .arg(std::env::current_exe().unwrap())
                .env(CHILD, "1")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let (i, l) = single(MAX_CONNS).await;
        let get = format!("GET / HTTP/1.1\r\nHost: {NAME}\r\n\r\n");
        let mut first = i.write(&get).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        answer(&mut t, "").await;
        assert_eq!(head(&mut first).await[0], "HTTP/1.1 200 OK");
        ends(&mut t).await;
        drop(t);

        let mut taken: Vec<_> = std::iter::from_fn(|| std::fs::File::open("/dev/null").ok()).collect();
        taken.pop();
        let mut next = i.write(&get).await;
        stuck(&mut Box::pin(ends(&mut next))).await;
        // Освободилось не у входа — ждёт и дальше: проба была, и была отказом.
        drop(taken);
        stuck(&mut Box::pin(async { drop(l.accept().await) })).await;
        drop(first);
        answer(&mut soon(l.accept()).await.unwrap().0, "").await;
        assert_eq!(head(&mut next).await[0], "HTTP/1.1 200 OK");
        i.fin().await;
    }

    // B14. Мутации: строка на каждый отказ; путь в строке; не забывать отказ после удачи; после снятия
    // пути → красный.
    #[tokio::test]
    async fn ingress_logs_target_error_once() {
        let i = ingress("127.0.0.1:0", MAX_CONNS).await;
        let p = i.d.join("a.sock");
        i.x.set(on_name(vec![hop("/secret", "app", &Dest::Unix(p.clone()))])).unwrap();
        let ask = async || i.raw("GET /secret/x?token=1 HTTP/1.1", &format!("Host: {NAME}\r\nX-Custom: header\r\n")).await.0;
        let lines = || log::take_lines().into_iter().filter(|l| l.contains("вход")).collect::<Vec<_>>();
        lines();
        assert_eq!((ask().await, ask().await), (502, 502));
        let said = lines();
        assert!(said.len() == 1 && said[0].starts_with("W вход: запрос к цели модуля app не удался (сокет "), "{said:?}");
        for own in ["secret", "token", "header", NAME, "127.0.0.1"] {
            assert!(!said[0].contains(own), "{own}: {said:?}");
        }
        target(&i, "a");
        assert_eq!(ask().await, 200);
        std::fs::remove_file(&p).unwrap();
        assert_eq!((ask().await, ask().await), (502, 502));
        assert_eq!(lines().len(), 1);
        // Путь сняли и опубликовали снова — цель прежняя, отказ новый.
        let t = Table::clone(&i.x.x.table.borrow());
        i.x.set(Table::default()).unwrap();
        by_itself(|| i.x.set(t.clone()).is_ok());
        assert_eq!((ask().await, lines().len()), (502, 1));
        i.fin().await;
    }

    // Тело оборвал клиент: цель исправна. Мутация: любой отказ — на цель → красный.
    #[tokio::test]
    async fn ingress_client_abort_is_not_target_error() {
        let (i, l) = single(MAX_CONNS).await;
        log::take_lines();
        let mut c = i.write(format!("POST / HTTP/1.1\r\nHost: {NAME}\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\nмусор\r\n")).await;
        let (mut t, _) = soon(l.accept()).await.unwrap();
        head(&mut t).await;
        let mut rest = Vec::new();
        soon(t.read_to_end(&mut rest)).await.unwrap();
        soon(c.read_to_end(&mut rest)).await.unwrap();
        let said = log::take_lines();
        assert!(!said.iter().any(|l| l.contains("вход")), "{said:?}");
        i.fin().await;
    }
}
