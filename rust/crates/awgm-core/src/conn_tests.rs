use std::convert::Infallible;
use std::io::{ErrorKind, Write};
use std::os::fd::AsRawFd;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::routing::get;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::task::yield_now;
use tokio::time::advance;

use super::*;
use crate::module::proxy::tests::{ends as gone, listen, opened, px, reads as takes, soon, tcp_pair};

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

// B16. Мутация: место кончается вместе с обслуживанием HTTP (не уносить `Slot` в туннель) → красный.
#[tokio::test]
async fn conn_slot_held_by_tunnel() {
    let x = px().await;
    let (addr, conns, accept) = listen(&x).await;
    let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws").await;
    // Обслуживание HTTP у открытого туннеля уже кончилось.
    accept.abort();
    soon(conns.clone().drain()).await;
    assert_eq!(conns.open(), 1);
    c.write_all(b"in").await.unwrap();
    takes(&mut m, "in").await;
    assert_eq!(conns.open(), 1);
    drop(c);
    gone(&mut m).await;
    soon(async {
        while conns.open() > 0 {
            yield_now().await;
        }
    })
    .await;
    x.fin().await;
}

/// Включены ли проверки, через сколько секунд молчания, как часто и сколько раз.
pub(crate) fn keepalive_of(s: &TcpStream) -> [libc::c_int; 4] {
    [(libc::SOL_SOCKET, libc::SO_KEEPALIVE), (libc::IPPROTO_TCP, libc::TCP_KEEPIDLE), (libc::IPPROTO_TCP, libc::TCP_KEEPINTVL), (libc::IPPROTO_TCP, libc::TCP_KEEPCNT)].map(|(level, name)| option_of(s, level, name))
}

pub(crate) fn option_of(s: &TcpStream, level: libc::c_int, name: libc::c_int) -> libc::c_int {
    let mut v: libc::c_int = 0;
    let mut len = size_of_val(&v) as libc::socklen_t;
    // SAFETY: дескриптор открыт; `v` и `len` живут весь вызов, `len` — размер `v`.
    let rc = unsafe { libc::getsockopt(s.as_raw_fd(), level, name, (&raw mut v).cast(), &raw mut len) };
    assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
    v
}
