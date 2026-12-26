//! Соединения панели (B14–B18): одно обслуживание для всех её слушателей, чтобы клиент без входа не занял ядро.
//! Заголовки — за срок, он же и на простой между запросами; мест — два запаса: сети и самого роутера. Нет места —
//! соединение ждёт в очереди ядра Linux. Поток, ответ и туннель под срок не попадают.

use std::collections::HashMap;
use std::future::poll_fn;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::AsRawFd;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpStream;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;
use tower_service::Service;

use crate::auth::limit::{ClientKey, Peer};
use crate::ingress;
use crate::module::proxy::Watched;
use crate::sys::accept::Acceptor;

/// Мест соединениям из сети и с самого роутера (KeenDNS, команды ядра): сеть не займёт места роутера. Числа — до
/// замера на KN-1810.
pub const LAN_MAX: usize = 40;
pub const LOCAL_MAX: usize = 24;
/// С одного адреса сети; у браузера — до 6 на вкладку.
pub const PER_ADDR_MAX: usize = 24;
/// На заголовки запроса и на простой между запросами.
pub const HEADERS_WAIT: Duration = Duration::from_secs(5);
/// Столько клиент может не подтверждать отправленное ему.
pub const USER_TIMEOUT_MS: libc::c_int = 30_000;
/// Чтение hyper, не больше; заголовки длиннее — 431. Без предела память соединения — до 400 КиБ.
const BUF: usize = 16 * 1024;
/// Панель: сокет, файл раздачи, сокет модуля; вход публикаций: клиент и цель; 256 — ядро, модули, `core.sock`, RCI.
pub const NOFILE_NEED: u64 = ((LAN_MAX + LOCAL_MAX) * 3 + ingress::MAX_CONNS * 2 + 256) as u64;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub lan: usize,
    pub local: usize,
    pub per_addr: usize,
}

impl Limits {
    pub const PANEL: Limits = Limits { lan: LAN_MAX, local: LOCAL_MAX, per_addr: PER_ADDR_MAX };
}

#[derive(Clone)]
pub struct Conns {
    x: Arc<Inner>,
}

struct Inner {
    app: Router,
    lan: Arc<Semaphore>,
    local: Arc<Semaphore>,
    per_addr: usize,
    /// Занятые места по клиентам.
    open: Mutex<HashMap<ClientKey, usize>>,
    /// Место освободилось — и дескриптор.
    freed: Notify,
    /// Остановка. Приёмник — у каждого соединения, пока его обслуживает HTTP.
    stop: watch::Sender<bool>,
}

/// Место одного соединения, до его конца — и конца его туннеля.
pub(crate) struct Slot {
    x: Arc<Inner>,
    key: ClientKey,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = lock(&self.x.open);
        if let Some(n) = open.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.key);
            }
        }
        drop(open);
        self.x.freed.notify_waiters();
    }
}

/// Замок не держится через `await`; отравление — паника в коротком участке, данные годны.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Conns {
    pub fn new(app: Router, limits: Limits) -> Conns {
        let [lan, local] = [limits.lan, limits.local].map(|n| Arc::new(Semaphore::new(n)));
        Conns { x: Arc::new(Inner { app, lan, local, per_addr: limits.per_addr, open: Mutex::default(), freed: Notify::new(), stop: watch::Sender::new(false) }) }
    }

    /// Приём, пока задачу не снимут: адрес свободен, когда она кончилась. Принятые соединения её переживают.
    pub fn accept(&self, at: Acceptor) -> JoinHandle<()> {
        tokio::spawn(self.clone().run(at))
    }

    /// Плавная остановка: простаивающие соединения закрываются, идущие запросы дожидаются. Приём к этому времени
    /// снят; открытые туннели не в счёт.
    pub async fn drain(self) {
        self.x.stop.send_replace(true);
        self.x.stop.closed().await;
    }

    #[cfg(test)]
    pub fn open(&self) -> usize {
        lock(&self.x.open).values().sum()
    }

    async fn run(self, at: Acceptor) {
        let pool = if at.local_addr().is_ok_and(|a| a.ip().is_loopback()) { &self.x.local } else { &self.x.lan };
        let mut http = http1::Builder::new();
        http.timer(TokioTimer::new()).header_read_timeout(HEADERS_WAIT).max_buf_size(BUF);
        // Запас не закрывается.
        while let Ok(held) = pool.clone().acquire_owned().await {
            let (s, remote) = loop {
                tokio::select! {
                    got = poll_fn(|cx| at.poll_accept(cx)) => break got,
                    // Приёму могло не хватить дескриптора — теперь он есть.
                    () = self.x.freed.notified() => {}
                }
            };
            let Ok(s) = s.set_nonblocking(true).and_then(|()| TcpStream::from_std(s)) else { continue };
            // Свой адрес принятого соединения известен всегда; иначе — не «за прокси»: у прямых правила строже.
            let local = s.local_addr().unwrap_or(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
            let peer = Peer { remote, local };
            let Some(slot) = self.place(&peer, held) else { continue };
            tune(&s);
            let app = self.x.app.clone();
            let serve = service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(ConnectInfo(peer));
                req.extensions_mut().insert(slot.clone());
                app.clone().call(req)
            });
            let conn = http.serve_connection(TokioIo::new(Watched::new(s)), serve).with_upgrades();
            // Приёмник — до запуска задачи: остановка ждёт и её.
            let mut stop = self.x.stop.subscribe();
            tokio::spawn(async move {
                let mut conn = pin!(conn);
                tokio::select! {
                    _ = conn.as_mut() => return,
                    _ = stop.wait_for(|on| *on) => conn.as_mut().graceful_shutdown(),
                }
                let _ = conn.await;
            });
        }
    }

    /// Место принятому соединению; `held` — из запаса слушателя. Пришедшее с самого роутера занимает место роутера и
    /// на адресе сети: KeenDNS приходит и туда. `None` — закрыть сразу.
    fn place(&self, peer: &Peer, held: OwnedSemaphorePermit) -> Option<Arc<Slot>> {
        let (x, key) = (&self.x, ClientKey::of(peer));
        let router = key == ClientKey::Proxy;
        let permit = if router && !Arc::ptr_eq(held.semaphore(), &x.local) { x.local.clone().try_acquire_owned().ok()? } else { held };
        let mut open = lock(&x.open);
        let n = open.entry(key).or_default();
        // Своих адресов у пришедших через прокси роутера здесь нет — и счёта по адресу тоже.
        if !router && *n >= x.per_addr {
            return None;
        }
        *n += 1;
        drop(open);
        Some(Arc::new(Slot { x: x.clone(), key, _permit: permit }))
    }
}

/// B17: клиент, который не читает ответ, теряет соединение — срок считает ядро Linux. Действует и после `Upgrade`.
/// На ядре 4.9 с этим сроком число проб keepalive не действует: молчащее соединение рвётся после первой пробы без
/// ответа, около 70 с. Терминал и поток событий переподключаются сами.
fn tune(s: &TcpStream) {
    let ms = USER_TIMEOUT_MS;
    // SAFETY: дескриптор открыт, пока жив `s`; `ms` живёт весь вызов, длина — его. Отказа у TCP-сокета с этим
    // значением не бывает.
    unsafe { libc::setsockopt(s.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, (&raw const ms).cast(), size_of_val(&ms) as libc::socklen_t) };
}

/// Хватит ли процессу дескрипторов (B18).
#[derive(Debug, PartialEq, Eq)]
pub enum Nofile {
    Enough,
    Raised { to: u64 },
    Short { have: u64 },
}

fn nofile_plan(soft: u64, hard: u64, need: u64) -> Nofile {
    if soft >= need {
        Nofile::Enough
    } else if hard >= need {
        Nofile::Raised { to: need }
    } else {
        Nofile::Short { have: hard }
    }
}

/// Мягкий предел — до `need` или сколько позволит жёсткий. Поднятый наследуют и процессы модулей.
pub fn ensure_nofile(need: u64) -> Nofile {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `r` — наша живая rlimit, больше вызов ничего не пишет.
    let rc = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) };
    assert_eq!(rc, 0, "RLIMIT_NOFILE есть в каждом Linux");
    let plan = nofile_plan(r.rlim_cur, r.rlim_max, need);
    if let Nofile::Raised { to: n } | Nofile::Short { have: n } = plan {
        let have = std::mem::replace(&mut r.rlim_cur, n);
        // SAFETY: `r` — наша живая rlimit, вызов её только читает.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &r) } != 0 {
            return Nofile::Short { have };
        }
    }
    plan
}

#[cfg(test)]
pub(crate) mod tests {
    use std::convert::Infallible;
    use std::io::{ErrorKind, Write};
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::StatusCode;
    use axum::routing::get;
    use tokio::sync::mpsc;
    use tokio::task::yield_now;
    use tokio::time::advance;

    use super::*;
    use crate::module::proxy::tests::{keepalive_of, option_of, tcp_pair};

    /// Тело ответа: куски — от теста, конец — с концом отправителя.
    struct Chunks(mpsc::UnboundedReceiver<&'static str>);

    impl futures_core::Stream for Chunks {
        type Item = Result<&'static str, Infallible>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.0.poll_recv(cx).map(|c| c.map(Ok))
        }
    }

    struct Panel {
        addr: SocketAddr,
        conns: Conns,
        accept: JoinHandle<()>,
        /// Куски `/stream`: он открывается один раз.
        chunks: mpsc::UnboundedSender<&'static str>,
        /// Сокеты, ушедшие в туннель с `/up`.
        ups: mpsc::UnboundedReceiver<TcpStream>,
    }

    /// `/` и поток `/stream` с кусками из `rx`.
    pub(crate) fn streaming(rx: mpsc::UnboundedReceiver<&'static str>) -> Router {
        let rx = Arc::new(Mutex::new(Some(rx)));
        Router::new()
            .route("/", get(|| async { "ok" }))
            .route("/stream", get(move || async move { Body::from_stream(Chunks(lock(&rx).take().unwrap())) }))
    }

    /// Соединение с отправленным `raw`. Без ожидания: стоящие часы прыгнули бы.
    pub(crate) fn client(addr: SocketAddr, raw: &str) -> std::io::Result<TcpStream> {
        let mut c = std::net::TcpStream::connect(addr)?;
        c.write_all(raw.as_bytes())?;
        c.set_nonblocking(true)?;
        TcpStream::from_std(c)
    }

    fn panel(limits: Limits) -> Panel {
        let ((chunks, rx), (up, ups)) = (mpsc::unbounded_channel(), mpsc::unbounded_channel());
        let app = streaming(rx)
            .route("/up", get(move |mut req: Request| async move {
                let client = hyper::upgrade::on(&mut req);
                tokio::spawn(async move {
                    let c = client.await.unwrap().downcast::<TokioIo<Watched>>().unwrap();
                    let _ = up.send(c.io.into_inner().into_inner());
                });
                (StatusCode::SWITCHING_PROTOCOLS, [("connection", "upgrade"), ("upgrade", "x-test")])
            }));
        let at = Acceptor::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = at.local_addr().unwrap();
        let conns = Conns::new(app, limits);
        let accept = conns.accept(at);
        Panel { addr, conns, accept, chunks, ups }
    }

    impl Panel {
        fn client(&self, raw: &str) -> TcpStream {
            client(self.addr, raw).unwrap()
        }

        fn get(&self, path: &str) -> TcpStream {
            self.client(&format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n"))
        }
    }

    /// Обмен через сокеты — на стоящих часах tokio: пока тест уступает, а не ждёт, сами они не идут, и сроки не
    /// зависят от скорости машины. Граница — чтобы ошибка была провалом, а не вечным тестом.
    pub(crate) async fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let from = std::time::Instant::now();
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(from.elapsed() < Duration::from_secs(10), "не дождались");
            yield_now().await;
        }
    }

    /// Дать серверу дойти до ожидания.
    pub(crate) async fn settle() {
        for _ in 0..200 {
            yield_now().await;
        }
    }

    /// Читает до `end` включительно.
    pub(crate) async fn reads(c: &TcpStream, end: &str) -> String {
        let mut got = Vec::new();
        until(|| {
            match c.try_read_buf(&mut got) {
                Ok(n) => assert!(n > 0, "конец раньше {end:?}: {}", String::from_utf8_lossy(&got)),
                Err(e) => assert_eq!(e.kind(), ErrorKind::WouldBlock, "{e}"),
            }
            got.ends_with(end.as_bytes()).then_some(())
        })
        .await;
        String::from_utf8(got).unwrap()
    }

    /// Соединение кончилось; пришедшие байты — провал.
    pub(crate) fn closed(c: &TcpStream) -> bool {
        match c.try_read(&mut [0; 16]) {
            Ok(n) => {
                assert_eq!(n, 0, "байты вместо конца");
                true
            }
            Err(e) => e.kind() != ErrorKind::WouldBlock,
        }
    }

    async fn ends(c: &TcpStream) {
        until(|| closed(c).then_some(())).await;
    }

    async fn stays(c: &TcpStream) {
        settle().await;
        assert!(!closed(c), "соединение кончилось");
    }

    const MS: Duration = Duration::from_millis(1);

    // B14. Мутации: снять срок; 10 с → красный.
    #[tokio::test(start_paused = true)]
    async fn conn_header_deadline_5s() {
        let p = panel(Limits::PANEL);
        let c = p.client("GET / HTTP/1.1\r\nHo");
        until(|| (p.conns.open() == 1).then_some(())).await;
        settle().await;
        advance(4900 * MS).await;
        stays(&c).await;
        advance(200 * MS).await;
        ends(&c).await;
        until(|| (p.conns.open() == 0).then_some(())).await;
    }

    // Мутация: срок только до первого запроса → красный.
    #[tokio::test(start_paused = true)]
    async fn conn_idle_keepalive_closed_after_5s() {
        let p = panel(Limits::PANEL);
        let c = p.get("/");
        assert!(reads(&c, "ok").await.starts_with("HTTP/1.1 200 "));
        settle().await;
        advance(4900 * MS).await;
        stays(&c).await;
        advance(200 * MS).await;
        ends(&c).await;
    }

    // Мутация: срок на всё соединение → красный.
    #[tokio::test(start_paused = true)]
    async fn conn_streams_outlive_header_deadline() {
        let mut p = panel(Limits::PANEL);
        let (stream, tunnel) = (p.get("/stream"), p.client("GET /up HTTP/1.1\r\nHost: x\r\nConnection: upgrade\r\nUpgrade: x-test\r\n\r\n"));
        assert!(reads(&stream, "\r\n\r\n").await.starts_with("HTTP/1.1 200 "));
        assert!(reads(&tunnel, "\r\n\r\n").await.starts_with("HTTP/1.1 101 "));
        let far = until(|| p.ups.try_recv().ok()).await;
        for _ in 0..3 {
            settle().await;
            advance(20_000 * MS).await;
            settle().await;
            p.chunks.send("part").unwrap();
            reads(&stream, "4\r\npart\r\n").await;
            until(|| far.try_write(b"out").ok()).await;
            reads(&tunnel, "out").await;
        }
    }

    // Мутация: без предела буфера → ответа нет, красный.
    #[tokio::test(start_paused = true)]
    async fn conn_header_buffer_is_bounded() {
        let p = panel(Limits::PANEL);
        let c = p.client(&format!("GET / HTTP/1.1\r\nHost: x\r\nX: {}", "x".repeat(BUF)));
        until(|| (p.conns.open() == 1).then_some(())).await;
        assert!(reads(&c, "\r\n\r\n").await.starts_with("HTTP/1.1 431 "));
    }

    fn peer(remote: &str, local: &str) -> Peer {
        Peer { remote: format!("{remote}:50000").parse().unwrap(), local: format!("{local}:2222").parse().unwrap() }
    }

    fn take(pool: &Arc<Semaphore>) -> OwnedSemaphorePermit {
        pool.clone().try_acquire_owned().unwrap()
    }

    fn free(c: &Conns) -> (usize, usize) {
        (c.x.lan.available_permits(), c.x.local.available_permits())
    }

    // B16. Мутации: без счёта; счёт не убывает в `Drop` → красный.
    #[test]
    fn conn_per_addr_limit() {
        let c = Conns::new(Router::new(), Limits { lan: 8, local: 8, per_addr: 2 });
        let from = |remote: &str| c.place(&peer(remote, "192.168.1.1"), take(&c.x.lan));
        let (one, _two) = (from("192.168.1.5"), from("192.168.1.5"));
        assert!(one.is_some() && _two.is_some());
        assert!(from("192.168.1.5").is_none());
        let _other = from("192.168.1.6").expect("другой адрес");
        assert_eq!((free(&c), c.open()), ((5, 8), 3));
        drop(one);
        assert_eq!((free(&c), c.open()), ((6, 8), 2));
        let _again = from("192.168.1.5").expect("место освободилось");
        assert!(from("192.168.1.5").is_none());
    }

    // B16. Мутации: не менять запас; считать адрес и у пришедших с роутера → красный.
    #[test]
    fn conn_router_itself_takes_local_place() {
        let c = Conns::new(Router::new(), Limits { lan: 8, local: 3, per_addr: 2 });
        let keendns = || c.place(&peer("192.168.1.1", "192.168.1.1"), take(&c.x.lan));
        let mut held = Vec::new();
        for left in [2, 1, 0] {
            held.push(keendns().expect("место роутера"));
            assert_eq!(free(&c), (8, left));
        }
        assert!(keendns().is_none());
        assert_eq!(free(&c), (8, 0));
        held.pop();
        assert_eq!(free(&c), (8, 1));
        assert!(keendns().is_some());
    }

    // B16. Мутация: один общий запас → красный.
    #[test]
    fn conn_pools_independent() {
        let c = Conns::new(Router::new(), Limits { lan: 2, local: 1, per_addr: 8 });
        let _lan = [5, 6].map(|n| c.place(&peer(&format!("192.168.1.{n}"), "192.168.1.1"), take(&c.x.lan)).unwrap());
        assert_eq!(free(&c), (0, 1));
        assert!(c.place(&peer("127.0.0.1", "127.0.0.1"), take(&c.x.local)).is_some());
    }

    // B16. Мутации: без места — закрыть, а не ждать; место не возвращается → красный.
    #[tokio::test(start_paused = true)]
    async fn conn_full_pool_waits_then_served() {
        let p = panel(Limits { lan: 0, local: 1, per_addr: 1 });
        let first = p.get("/stream");
        reads(&first, "\r\n\r\n").await;
        let second = p.get("/");
        stays(&second).await;
        advance(2000 * MS).await;
        stays(&second).await;
        assert_eq!(p.conns.open(), 1);
        drop(first);
        assert!(reads(&second, "ok").await.starts_with("HTTP/1.1 200 "));
    }

    // B16. Слушатель сети берёт место сети, хоть клиент и с самого роутера: место роутера он меняет после приёма.
    // Мутация: запас всегда роутера → соединение ждёт, красный.
    #[tokio::test(start_paused = true)]
    async fn conn_lan_listener_takes_lan_place() {
        let conns = Conns::new(Router::new(), Limits { lan: 1, local: 0, per_addr: 1 });
        let at = Acceptor::bind("0.0.0.0:0".parse().unwrap()).unwrap();
        let addr = (Ipv4Addr::LOCALHOST, at.local_addr().unwrap().port()).into();
        conns.accept(at);
        ends(&client(addr, "").unwrap()).await;
    }

    // B17. Мутации: не ставить; не звать у принятых; ставить в `Watched::new` → красный.
    #[tokio::test]
    async fn conn_sockets_get_user_timeout() {
        let timeout = |s: &TcpStream| option_of(s, libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT);
        let s = Watched::new(tcp_pair().await.1).into_inner();
        assert_eq!((timeout(&s), keepalive_of(&s)), (0, [1, 60, 10, 3]));
        tune(&s);
        assert_eq!((timeout(&s), keepalive_of(&s)), (30_000, [1, 60, 10, 3]));
        // Принятый панелью — и в туннеле.
        let mut p = panel(Limits::PANEL);
        let _c = p.client("GET /up HTTP/1.1\r\nHost: x\r\nConnection: upgrade\r\nUpgrade: x-test\r\n\r\n");
        let far = until(|| p.ups.try_recv().ok()).await;
        assert_eq!((timeout(&far), keepalive_of(&far)), (30_000, [1, 60, 10, 3]));
    }

    // Мутации: без `graceful_shutdown`; `drain` не ждёт → красный.
    #[tokio::test(start_paused = true)]
    async fn conn_drain_closes_idle_waits_request() {
        let p = panel(Limits::PANEL);
        let (idle, busy) = (p.get("/"), p.get("/stream"));
        reads(&idle, "ok").await;
        reads(&busy, "\r\n\r\n").await;
        settle().await;
        p.accept.abort();
        let drained = tokio::spawn(p.conns.drain());
        ends(&idle).await;
        settle().await;
        assert!(!drained.is_finished(), "остановка не дождалась запроса");
        p.chunks.send("last").unwrap();
        drop(p.chunks);
        reads(&busy, "4\r\nlast\r\n0\r\n\r\n").await;
        ends(&busy).await;
        until(|| drained.is_finished().then_some(())).await;
    }

    // B18. Мутация: поднять до жёсткого молча → красный.
    #[test]
    fn nofile_plan_cases() {
        assert_eq!(NOFILE_NEED, 960);
        assert_eq!(nofile_plan(1024, 4096, 960), Nofile::Enough);
        assert_eq!(nofile_plan(256, 4096, 960), Nofile::Raised { to: 960 });
        assert_eq!(nofile_plan(256, 512, 960), Nofile::Short { have: 512 });
    }
}
