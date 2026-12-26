//! Прокси `/api/m/<имя>/*` к сокету модуля: метод, путь, строка запроса и
//! тело — без изменений; заголовки ядра и удостоверения клиента (`Cookie`, `Authorization`) модулю не
//! уходят; на публичных путях `Authorization` — его, а не панели, и доходит. Ответ и туннель вошедшего
//! кончаются вместе с его входом. Тела — потоком: SSE модуля доходит до клиента по событию, обрыв
//! клиента закрывает соединение с модулем. WebSocket после ответа 101 — туннель до конца любой
//! из сторон. Ответ модуля приходит на origin панели: куки он
//! не ставит, чужим origin (CORS) его не открывает, а HTML в нём не исполняется (`nosniff`,
//! CSP `sandbox`) — интерфейс модуля идёт только через подписанный канал `ui/`.

use std::io::{self, IoSlice};
use std::net::SocketAddr;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use awgm_proto::error::Code;
use awgm_proto::events::ModuleState;
use awgm_proto::{HEADER_CORE_VERSION, HEADER_MODULE};
use axum::BoxError;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode, Uri, Version};
use axum::response::{IntoResponse, Response};
use axum::serve::Listener;
use hyper::body::{Frame, Incoming, SizeHint};
use hyper_util::rt::TokioIo;
use hyper_util::server::conn::auto::upgrade;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, Interest, ReadBuf};
use tokio::net::{TcpListener, TcpStream, UnixStream, tcp, unix};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::Modules;
use crate::guard::Entry;
use crate::http::ApiError;
use crate::log;

/// Не чаще: продление — под общим замком сессий, а ввод идёт по байту.
const TOUCH_EVERY: Duration = Duration::from_secs(60);

/// Заголовки одного соединения (RFC 9110 §7.6.1): не пересылаются ни в одну сторону.
const HOP_BY_HOP: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// Названное в `Connection`: списки через запятую во всех его строках.
fn named(h: &HeaderMap) -> impl Iterator<Item = &str> {
    h.get_all(header::CONNECTION).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).map(str::trim)
}

/// Снимает заголовки соединения, названные в `Connection` (имена собираются до его снятия),
/// и `extra`. `Host` остаётся и названный: без него запрос негоден.
pub(crate) fn strip(h: &mut HeaderMap, extra: &[&str]) {
    let named: Vec<HeaderName> = named(h).filter_map(|t| HeaderName::from_bytes(t.as_bytes()).ok()).filter(|n| n != header::HOST).collect();
    for n in HOP_BY_HOP.iter().chain(&named) {
        h.remove(n);
    }
    for n in extra {
        h.remove(*n);
    }
}

/// Тело, о длине которого заголовки больше не говорят (`strip` снял), — кусками: у `GET` и `HEAD` hyper без
/// этого молча его бросает.
pub(crate) fn keep_body(h: &mut HeaderMap, body: &Body) {
    if !body.is_end_stream() && !h.contains_key(header::CONTENT_LENGTH) {
        h.insert(header::TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
    }
}

fn unavailable(name: &str, state: ModuleState) -> Response {
    ApiError::new(Code::ModuleUnavailable, format!("компонент {name} не работает"))
        .with_details(serde_json::json!({ "state": state }))
        .into_response()
}

pub async fn forward(modules: &Modules, name: &str, entry: Entry, req: Request) -> Response {
    let (Some(state), Some(sock)) = (modules.state(name), modules.sock(name)) else {
        return ApiError::new(Code::NotFound, format!("компонента {name} нет")).into_response();
    };
    let ws = req.headers().contains_key(header::UPGRADE);
    if ws && !websocket(&req) {
        return ApiError::new(Code::InvalidBody, "Upgrade: только websocket — GET по HTTP/1.1 с Connection: upgrade").into_response();
    }
    if state != ModuleState::Running {
        return unavailable(name, state);
    }
    match send(&sock, entry, req, ws).await {
        Some(r) => r,
        None => unavailable(name, modules.state(name).unwrap_or(state)),
    }
}

/// Рукопожатие WebSocket (RFC 6455 §4.1): только такой `Upgrade` дойдёт до модуля и только на нём действует
/// билет.
pub fn websocket(req: &Request) -> bool {
    upgrade_of(req).is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
}

/// На что клиент просит сменить протокол. В HTTP/1.0 такой смены нет (RFC 9110 §7.8).
pub(crate) fn upgrade_of(req: &Request) -> Option<&HeaderValue> {
    let h = req.headers();
    let asked = *req.method() == Method::GET && req.version() == Version::HTTP_11 && named(h).any(|t| t.eq_ignore_ascii_case("upgrade"));
    h.get(header::UPGRADE).filter(|_| asked)
}

/// `strip` снимает и эти два: при смене протокола они ставятся заново в обе стороны.
pub(crate) fn set_upgrade(h: &mut HeaderMap, to: HeaderValue) {
    h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    h.insert(header::UPGRADE, to);
}

/// Запрос модулю; `None` — сокет не открылся или соединение оборвалось до заголовков ответа.
/// `ws` — рукопожатие WebSocket: ответ 101 открывает туннель, любой другой — обычный.
async fn send(sock: &Path, entry: Entry, mut req: Request, ws: bool) -> Option<Response> {
    let stream = UnixStream::connect(sock).await.ok()?;
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.ok()?;
    // Соединение кончается само: ответ прочитан до конца либо его тело брошено клиентом. Но брошенное hyper сперва
    // дописывает, а модуль может не читать: брошено ожидание ответа — соединение рвётся сразу.
    let (waits, abandoned) = oneshot::channel::<()>();
    tokio::spawn(async move {
        tokio::select! {
            _ = conn.with_upgrades() => {}
            Err(_) = abandoned => {}
        }
    });
    let client = hyper::upgrade::on(&mut req);
    let (mut parts, body) = req.into_parts();
    strip(&mut parts.headers, &["cookie", HEADER_CORE_VERSION, HEADER_MODULE]);
    if !matches!(entry, Entry::Public) {
        parts.headers.remove(header::AUTHORIZATION);
    }
    // `from_bytes` приводит имя к нижнему регистру; `&'static str` с заглавными — паника.
    let core_version = HeaderName::from_bytes(HEADER_CORE_VERSION.as_bytes()).expect("имя заголовка годно");
    parts.headers.insert(core_version, HeaderValue::from_static(crate::VERSION));
    keep_body(&mut parts.headers, &body);
    if ws {
        set_upgrade(&mut parts.headers, HeaderValue::from_static("websocket"));
    }
    // Только путь и строка запроса: модулю — как клиент их прислал.
    parts.uri = parts.uri.path_and_query().cloned().map_or_else(|| Uri::from_static("/"), Uri::from);
    parts.version = Version::HTTP_11;
    let mut resp = tx.send_request(Request::from_parts(parts, body)).await.ok()?;
    let _ = waits.send(());
    let module = hyper::upgrade::on(&mut resp);
    let (mut parts, body) = resp.into_parts();
    strip(&mut parts.headers, &["set-cookie"]);
    let cors: Vec<HeaderName> = parts.headers.keys().filter(|n| n.as_str().starts_with("access-control-")).cloned().collect();
    for n in &cors {
        parts.headers.remove(n);
    }
    parts.headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    parts.headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    let body = Body::new(Leased { body, ended: Box::pin(entry.ended()) });
    if ws && parts.status == StatusCode::SWITCHING_PROTOCOLS {
        set_upgrade(&mut parts.headers, HeaderValue::from_static("websocket"));
        // Соединение клиента отдаётся после отправки 101. Не отдано (клиент ушёл) — соединение с
        // модулем закрывается.
        tokio::spawn(async move {
            let (Ok(c), Ok(m)) = (client.await, module.await) else { return };
            match (upgrade::downcast::<TokioIo<Watched>>(c), m.downcast::<TokioIo<UnixStream>>()) {
                (Ok(c), Ok(m)) => tunnel((c.io.into_inner().into_inner(), c.read_buf), (m.io.into_inner(), m.read_buf), &entry).await,
                // Панель слушает TCP, модуль — unix-сокет: другого типа не бывает.
                _ => log::error("туннель WebSocket: соединение не того типа"),
            }
        });
    }
    Some(Response::from_parts(parts, body))
}

/// Тело ответа модуля до конца входа. Конец входа — обрыв, а не конец тела: недосланное не сойдёт за целое.
struct Leased {
    body: Incoming,
    ended: Pin<Box<dyn Future<Output = ()> + Send>>,
}

impl HttpBody for Leased {
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        if self.ended.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err("вход закончился".into())));
        }
        Pin::new(&mut self.body).poll_frame(cx).map_err(Into::into)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

/// Сокет клиента под hyper, который ждёт ответа цели. Сам hyper видит уход клиента только чтением, а не читает,
/// пока тело не берёт цель или пока лежит начало следующего запроса. Здесь уход — отказ `poll_flush`: его hyper
/// зовёт всякий раз, когда писать больше нечего. Клиента, ушедшего с непереданным остатком, видно не сразу: см.
/// `keepalive`.
pub(crate) struct Watched {
    r: Arc<tcp::OwnedReadHalf>,
    w: tcp::OwnedWriteHalf,
    /// `None` — ушёл.
    gone: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl Watched {
    pub(crate) fn new(s: TcpStream) -> Watched {
        keepalive(&s);
        let (r, w) = s.into_split();
        let r = Arc::new(r);
        let seen = r.clone();
        // `PRIORITY` — как у `Side::closed`.
        let gone = Box::pin(async move { drop(seen.ready(Interest::PRIORITY).await) });
        Watched { r, w, gone: Some(gone) }
    }

    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.w.local_addr()
    }

    /// Сокет без наблюдателя — туннелю.
    pub(crate) fn into_inner(self) -> TcpStream {
        drop(self.gone);
        let r = Arc::into_inner(self.r).expect("вторая ссылка — у наблюдателя");
        r.reunite(self.w).expect("половины одного сокета")
    }
}

/// Проверки ядра ОС, жив ли молчащий клиент. Нужны для ушедшего с непереданным остатком: конец соединения идёт за
/// последним байтом, и иначе о таком уходе не узнать. На принятом, а не на слушателе: соединение, пришедшее между
/// `bind` и настройкой, осталось бы без них.
fn keepalive(s: &TcpStream) {
    for (level, name, value) in [
        (libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1),
        (libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, 60),
        (libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, 10),
        (libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 3),
    ] {
        let value: libc::c_int = value;
        // SAFETY: дескриптор открыт, пока жив `s`; `value` живёт весь вызов, длина — его. Отказа у TCP-сокета с
        // этими значениями не бывает.
        unsafe { libc::setsockopt(s.as_raw_fd(), level, name, (&raw const value).cast(), size_of_val(&value) as libc::socklen_t) };
    }
}

impl AsyncRead for Watched {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let s: &TcpStream = (*self.r).as_ref();
        loop {
            ready!(s.poll_read_ready(cx))?;
            match s.try_read_buf(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                r => return Poll::Ready(r.map(drop)),
            }
        }
    }
}

impl AsyncWrite for Watched {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.w).poll_write(cx, b)
    }

    fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.w).poll_write_vectored(cx, b)
    }

    fn is_write_vectored(&self) -> bool {
        self.w.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(gone) = &mut self.gone {
            if gone.as_mut().poll(cx).is_pending() {
                return Poll::Ready(Ok(()));
            }
            self.gone = None;
        }
        Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.w).poll_shutdown(cx)
    }
}

/// Слушатель панели: уход её клиентов виден так же.
pub(crate) struct Clients(pub(crate) TcpListener);

impl Listener for Clients {
    type Io = Watched;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Watched, SocketAddr) {
        let (s, from) = Listener::accept(&mut self.0).await;
        (Watched::new(s), from)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

/// Читающая половина сокета, конец которого виден и без чтения.
pub(crate) trait Side: AsyncRead + Unpin + Send {
    /// Сокет закрыт с той стороны, даже если непрочитанное ещё лежит. `PRIORITY`: в его
    /// готовность входит конец чтения, а сами байты (`READABLE`) — нет, они будили бы без конца;
    /// срочных данных tokio у этих сокетов не ждёт.
    fn closed(&self) -> impl Future<Output = ()> + Send;
}

impl Side for tcp::ReadHalf<'_> {
    async fn closed(&self) {
        let _ = self.ready(Interest::PRIORITY).await;
    }
}

impl Side for unix::ReadHalf<'_> {
    async fn closed(&self) {
        let _ = self.ready(Interest::PRIORITY).await;
    }
}

/// Сокет туннеля: делится на половины без копии.
pub(crate) trait Socket: AsyncRead + AsyncWrite + Unpin + Send + 'static {
    fn halves(&mut self) -> (impl Side, impl AsyncWrite + Unpin + Send);
}

impl Socket for TcpStream {
    fn halves(&mut self) -> (impl Side, impl AsyncWrite + Unpin + Send) {
        self.split()
    }
}

impl Socket for UnixStream {
    fn halves(&mut self) -> (impl Side, impl AsyncWrite + Unpin + Send) {
        self.split()
    }
}

/// `head` и всё из `r` — в `w`, до конца `r`. Конец виден и пока `w` не принимает: дальше `r`
/// отдаётся, только пока `w` принимает сразу. Отказ записи — конец другой стороны, о нём скажет её
/// `pump`, отдав остаток. `seen` видит все байты по порядку.
pub(crate) async fn pump(head: Bytes, r: &mut impl Side, w: &mut (impl AsyncWrite + Unpin), mut seen: impl FnMut(&[u8])) {
    seen(&head);
    let mut buf = vec![0; 8 * 1024];
    let mut chunk = &head[..];
    loop {
        let sent = tokio::select! {
            biased;
            sent = w.write_all(chunk) => sent,
            // Сюда — только если запись встала: при исчерпанном бюджете задачи `select!` не
            // опрашивает ни одной ветви.
            () = r.closed() => return,
        };
        if sent.is_err() {
            return r.closed().await;
        }
        match r.read(&mut buf).await {
            Ok(n) if n > 0 => {
                chunk = &buf[..n];
                seen(chunk);
            }
            _ => return,
        }
    }
}

/// Сокет и байты, прочитанные из него вместе с рукопожатием.
pub(crate) type Conn<S> = (S, Bytes);

/// Байты в обе стороны до конца любой из них; выход закрывает обе. `seen` видит байты клиента.
pub(crate) async fn pumps((mut c, c_head): Conn<impl Socket>, (mut m, m_head): Conn<impl Socket>, seen: impl FnMut(&[u8])) {
    let ((mut cr, mut cw), (mut mr, mut mw)) = (c.halves(), m.halves());
    // Половины — в случайном порядке: первая всегда съедала бы бюджет задачи.
    tokio::select! {
        () = pump(c_head, &mut cr, &mut mw, seen) => {}
        () = pump(m_head, &mut mr, &mut cw, |_| ()) => {}
    }
}

/// Заголовки кадров WebSocket (RFC 6455 §5.2) в потоке клиента. Ввод пользователя идёт двоичными
/// кадрами; pong браузер шлёт сам, текстовые (ack на вывод) — страница, и тоже без человека.
#[derive(Default)]
struct Frames {
    /// Начало заголовка, пришедшего не целиком, и сколько его есть.
    head: [u8; 14],
    have: usize,
    /// Сколько байт тела впереди.
    left: u64,
}

impl Frames {
    /// Начался ли в `b` ввод: продолжение (opcode 0) не в счёт. Негодный кадр — дело модуля; здесь после него
    /// ввода уже не видно.
    fn input(&mut self, mut b: &[u8]) -> bool {
        let mut input = false;
        loop {
            let body = usize::try_from(self.left).unwrap_or(usize::MAX).min(b.len());
            self.left -= body as u64;
            let Some((&byte, rest)) = b[body..].split_first() else { return input };
            b = rest;
            self.head[self.have] = byte;
            self.have += 1;
            if self.have < 2 {
                continue;
            }
            let (opcode, masked, len) = (self.head[0] & 0x0f, self.head[1] & 0x80 != 0, self.head[1] & 0x7f);
            if !masked || !matches!(opcode, 0..=2 | 8..=10) {
                self.left = u64::MAX;
                continue;
            }
            let long = match len {
                126 => 2,
                127 => 8,
                _ => 0,
            };
            // За длиной — маска, 4 байта.
            if self.have < 2 + long + 4 {
                continue;
            }
            self.left = match long {
                0 => len.into(),
                _ => self.head[2..2 + long].iter().fold(0, |n, b| n << 8 | u64::from(*b)),
            };
            self.have = 0;
            input |= opcode == 2;
        }
    }
}

/// Байты в обе стороны до конца любой из них или входа `entry`: выход, обе закрыты. Кадра Close при этом нет —
/// страница видит обрыв (1006). Ввод клиента продлевает сессию, вывод модуля — нет.
async fn tunnel(c: Conn<TcpStream>, m: Conn<UnixStream>, entry: &Entry) {
    let mut touched = Instant::now();
    let mut frames = Frames::default();
    let touch = |b: &[u8]| {
        if frames.input(b) && touched.elapsed() >= TOUCH_EVERY && let Some(l) = entry.lease() {
            l.touch();
            touched = Instant::now();
        }
    };
    tokio::select! {
        // Конец входа — первым: пришедшее вместе с ним дальше не идёт.
        biased;
        () = entry.ended() => {}
        () = pumps(c, m, touch) => {}
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::convert::Infallible;
    use std::net::SocketAddr;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use std::time::Duration;

    use axum::Router;
    use axum::response::sse::{self, Sse};
    use axum::routing::{any, get};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::net::{TcpListener, UnixListener};
    use tokio::sync::{mpsc, oneshot};
    use tokio::task::{JoinHandle, coop, yield_now};
    use tower::ServiceExt;

    use super::*;
    use crate::auth::Auth;
    use crate::auth::limit::Peer;
    use crate::auth::session::{self, COOKIE, Lookup, Who};
    use crate::http::{App, router};
    use crate::module::{Boot, Paths, Registry, test_module};
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{FakeNdms, TmpDir, guarded};
    use crate::tunnel::supervisor;
    use crate::tunnel::world::test_world;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");

    /// Запрос, принятый фейковым модулем: метод, путь со строкой запроса, заголовки, тело.
    type Seen = Arc<Mutex<Vec<(Method, String, HeaderMap, Bytes)>>>;

    /// Поток SSE фейкового модуля: событие 1, ожидание `go`, событие 2, конец. `Drop` — признак
    /// «соединение с модулем закрыто» (сервер модуля бросает тело ответа с соединением).
    struct ModSse {
        step: u8,
        go: oneshot::Receiver<()>,
        closed: Option<oneshot::Sender<()>>,
    }

    impl futures_core::Stream for ModSse {
        type Item = Result<sse::Event, Infallible>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let ev = |n: u8| Poll::Ready(Some(Ok(sse::Event::default().event("hello.s").data(json!({"step": n}).to_string()))));
            match self.step {
                0 => {
                    self.step = 1;
                    ev(1)
                }
                1 => {
                    let _ = std::task::ready!(Pin::new(&mut self.go).poll(cx));
                    self.step = 2;
                    ev(2)
                }
                _ => Poll::Ready(None),
            }
        }
    }

    impl Drop for ModSse {
        fn drop(&mut self) {
            if let Some(tx) = self.closed.take() {
                let _ = tx.send(());
            }
        }
    }

    type SseSlot = Arc<Mutex<Option<(oneshot::Receiver<()>, oneshot::Sender<()>)>>>;

    struct Px {
        _f: FakeNdms,
        _d: TmpDir,
        m: Modules,
        app: Router,
        auth: Auth,
        /// Сессия, которой вошла страница.
        token: String,
        seen: Seen,
        sse: SseSlot,
        _hooks: mpsc::Sender<Hook>,
    }

    /// Модули-скрипты: `hello` готов (`running`), `slow` не готов (`starting`), `bad` падает до
    /// готовности (`failed`); на сокете каждого — фейковый сервер модуля. У `hello` есть публичный путь.
    async fn px() -> Px {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("proxy");
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let t = supervisor::spawn(w.clone(), rx, Box::new(std::fs::File::open("/dev/urandom").unwrap()), || 1);
        let mut hello = test_module(&d, "hello", "exec sleep 1000");
        Arc::make_mut(&mut hello.manifest).public = vec!["/api/m/hello/pub".into()];
        let mods = vec![
            hello,
            test_module(&d, "slow", "exec sleep 1000"),
            test_module(&d, "bad", "exit 1"),
        ];
        let mut tap = w.bus.tap();
        let m = crate::module::spawn(Registry::of(mods), Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") }, w.bus.clone(), Some(t.clone()), Boot::Run);
        m.ready(&"hello".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        while m.state("bad") != Some(ModuleState::Failed) {
            tap.recv().await.unwrap();
        }
        assert_eq!(m.state("hello"), Some(ModuleState::Running));
        let (seen, sse): (Seen, SseSlot) = Default::default();
        let (s, slot) = (seen.clone(), sse.clone());
        let record = move |req: Request| async move {
            let (p, body) = req.into_parts();
            let b = body.collect().await.unwrap().to_bytes();
            s.lock().unwrap().push((p.method, p.uri.to_string(), p.headers, b));
            (
                [
                    ("x-mod", "1"),
                    ("connection", "keep-alive, x-hop"),
                    ("x-hop", "1"),
                    ("keep-alive", "timeout=5"),
                    ("set-cookie", "sid=evil"),
                    ("access-control-allow-origin", "*"),
                    ("access-control-allow-credentials", "true"),
                    ("content-type", "text/html"),
                    ("content-security-policy", "default-src *"),
                ],
                "<script>alert(1)</script>",
            )
        };
        let fake = Router::new()
            .route("/api/m/hello/err409", any(|| async { (StatusCode::CONFLICT, r#"{"code":"version_mismatch","message":"m"}"#) }))
            .route("/api/m/hello/err400", any(|| async { (StatusCode::BAD_REQUEST, r#"{"code":"hello.note_too_long","message":"m"}"#) }))
            .route(
                "/api/m/hello/sse",
                get(move || async move {
                    let (go, closed) = slot.lock().unwrap().take().unwrap();
                    Sse::new(ModSse { step: 0, go, closed: Some(closed) })
                }),
            )
            .fallback(record);
        // Фейк слушает и сокеты `slow` и `bad`: запрос в обход проверки состояния дошёл бы.
        for name in ["hello", "slow", "bad"] {
            let l = UnixListener::bind(m.sock(name).unwrap()).unwrap();
            let fake = fake.clone();
            tokio::spawn(async move { axum::serve(l, fake).await });
        }
        let exclusive = crate::module::exclusive::Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), Registry::of(Vec::new()));
        let access = crate::testutil::access(&w, &d);
        let auth = access.auth.clone();
        let token = auth.sessions.create(Who { login: "admin".into(), method: session::Method::Router }, None);
        let app = router(App { system: Default::default(), stats: crate::sys::stats::Stats::idle(), tunnels: t, modules: m.clone(), exclusive, ports: crate::testutil::ports(&w, m.clone()), publications: crate::testutil::publications(&w, m.clone()), bus: w.bus.clone(), installer: crate::module::install::Installer::idle(crate::module::disk::empty_catalog()), access });
        Px { _f: f, _d: d, m, app, auth, token, seen, sse, _hooks: hooks }
    }

    impl Px {
        async fn send(&self, req: axum::http::request::Builder, body: &str) -> Response {
            let Lookup::Live(lease) = self.auth.sessions.lookup(&self.token) else { panic!("сессии нет") };
            let req = req.extension(Entry::Session(lease));
            self.app.clone().oneshot(req.body(Body::from(body.to_owned())).unwrap()).await.unwrap()
        }

        async fn logout(&self) {
            let req = Request::builder().method("POST").uri("/api/auth/logout").header("Cookie", format!("{COOKIE}={}", self.token));
            assert_eq!(self.send(req, "").await.status(), StatusCode::NO_CONTENT);
        }

        async fn call(&self, method: &str, path: &str) -> (StatusCode, Value) {
            let r = self.send(Request::builder().method(method).uri(path), "").await;
            let s = r.status();
            let b = r.into_body().collect().await.unwrap().to_bytes();
            (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
        }

        async fn fin(self) {
            self.m.shutdown().await;
        }
    }

    /// Следующий кадр SSE (до `\n\n`) из тела.
    async fn frame(body: &mut Body, buf: &mut Vec<u8>) -> String {
        loop {
            if let Some(i) = buf.windows(2).position(|w| w == b"\n\n") {
                let f: Vec<u8> = buf.drain(..i + 2).collect();
                return String::from_utf8(f).unwrap();
            }
            let f = body.frame().await.expect("поток кончился").unwrap();
            buf.extend_from_slice(f.data_ref().unwrap());
        }
    }

    // Мутация: модулю путь без префикса `/api/m/hello` → путь у модуля другой, красный.
    #[tokio::test]
    async fn proxy_forwards_path_query_method_body_unchanged() {
        let x = px().await;
        let r = x.send(Request::builder().method("PUT").uri("/api/m/hello/note?x=1"), "тело\u{0}байты").await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers().get("x-mod").map(|v| v.as_bytes()), Some(&b"1"[..]));
        assert!(r.headers().get("connection").is_none(), "{:?}", r.headers());
        let b = r.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&b[..], b"<script>alert(1)</script>");
        let seen = x.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        let (m, uri, _, body) = &seen[0];
        assert_eq!((m.as_str(), uri.as_str(), &body[..]), ("PUT", "/api/m/hello/note?x=1", "тело\u{0}байты".as_bytes()));
        x.fin().await;
    }

    // Ответ модуля на origin панели: куки не ставятся, HTML не исполняется; hop-by-hop и
    // названные в `Connection` — сняты. Мутация: не снимать `Set-Cookie` / без `nosniff` /
    // без CSP / без разбора `Connection` / не снимать `access-control-*` → красный.
    #[tokio::test]
    async fn proxy_response_cannot_act_on_panel_origin() {
        let x = px().await;
        let r = x.send(Request::builder().uri("/api/m/hello/page"), "").await;
        assert_eq!(r.status(), StatusCode::OK);
        let h = r.headers();
        for gone in ["set-cookie", "x-hop", "keep-alive", "connection", "access-control-allow-origin", "access-control-allow-credentials"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get("content-type").unwrap(), "text/html");
        assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(h.get_all("content-security-policy").iter().collect::<Vec<_>>(), ["sandbox"]);
        x.fin().await;
    }

    // Мутация: без разбора `Connection` → `x-secret` у модуля; без списка hop-by-hop →
    // `keep-alive`/`te`/`proxy-authorization` у модуля; снимать и названный `Host`. Красный.
    #[tokio::test]
    async fn proxy_strips_request_hop_by_hop() {
        let x = px().await;
        let req = Request::builder()
            .uri("/api/m/hello/x")
            .header("Host", "192.168.1.1")
            .header("Connection", "keep-alive, X-Secret, Host")
            .header("X-Secret", "1")
            .header("Keep-Alive", "timeout=5")
            .header("TE", "trailers")
            .header("Proxy-Authorization", "Basic eDp5")
            .header("X-Custom", "1");
        assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
        let h = x.seen.lock().unwrap()[0].2.clone();
        for gone in ["connection", "x-secret", "keep-alive", "te", "proxy-authorization"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get("x-custom").unwrap(), "1");
        assert_eq!(h.get("host").unwrap(), "192.168.1.1");
        x.fin().await;
    }

    // ADR-0024 п.4: `Authorization` публичного пути — модуля. Мутации: срезать и здесь; не срезать `Cookie`
    // (в допуске и в прокси) → красный.
    #[tokio::test]
    async fn proxy_public_keeps_authorization_strips_cookie() {
        let x = px().await;
        let stack = guarded(x.app.clone(), x.auth.clone(), x.m.clone());
        let peer = Peer { remote: "192.168.1.5:40000".parse().unwrap(), local: "192.168.1.1:80".parse().unwrap() };
        for (path, authorization) in [("/api/m/hello/pub/rpc", Some("Bearer module")), ("/api/m/hello/x", None)] {
            let req = Request::builder()
                .uri(path)
                .header("Host", "192.168.1.1")
                .header("Cookie", format!("{COOKIE}={}", x.token))
                .header("Authorization", "Bearer module")
                .extension(axum::extract::ConnectInfo(peer));
            assert_eq!(stack.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap().status(), StatusCode::OK, "{path}");
            let h = x.seen.lock().unwrap().pop().unwrap().2;
            assert_eq!(h.get("authorization").map(|v| v.to_str().unwrap()), authorization, "{path}");
            assert!(h.get("cookie").is_none(), "{path}: {h:?}");
        }
        x.fin().await;
    }

    // Мутация: не срезать `Authorization` → он у модуля, красный.
    #[tokio::test]
    async fn proxy_strips_auth_headers_and_sets_core_version() {
        let x = px().await;
        let req = Request::builder()
            .uri("/api/m/hello/x")
            .header("Cookie", "sid=1")
            .header("Authorization", "Basic eDp5")
            .header("Awgm-Core-Version", "9")
            .header("Awgm-Module", "x")
            .header("X-Custom", "1");
        assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
        let h = x.seen.lock().unwrap()[0].2.clone();
        for gone in ["cookie", "authorization", "awgm-module"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get_all("awgm-core-version").iter().collect::<Vec<_>>(), [crate::VERSION]);
        assert_eq!(h.get("x-custom").unwrap(), "1");
        x.fin().await;
    }

    // Мутация: без проверки состояния → запрос дошёл до фейка на сокете `slow`, красный.
    #[tokio::test]
    async fn proxy_503_before_ready_and_when_failed() {
        let x = px().await;
        for (name, state) in [("slow", "starting"), ("bad", "failed")] {
            let (s, v) = x.call("GET", &format!("/api/m/{name}/x")).await;
            assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("module_unavailable")), "{v}");
            assert_eq!(v["details"]["state"], state, "{v}");
        }
        let (s, v) = x.call("GET", "/api/m/nope/x").await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{v}");
        let (s, _) = x.call("GET", "/api/m/nope").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }

    #[tokio::test]
    async fn proxy_module_error_passes_through() {
        let x = px().await;
        for (path, status, code) in [("err409", StatusCode::CONFLICT, "version_mismatch"), ("err400", StatusCode::BAD_REQUEST, "hello.note_too_long")] {
            let (s, v) = x.call("POST", &format!("/api/m/hello/{path}")).await;
            assert_eq!((s, v["code"].as_str()), (status, Some(code)), "{v}");
        }
        x.fin().await;
    }

    // F16: модуль держит поток до `go` — первое событие читается до конца ответа. Мутация:
    // собрать тело (`collect`) перед ответом → чтение первого события ждёт вечно (тест висит).
    #[tokio::test]
    async fn proxy_sse_streams_before_end() {
        let x = px().await;
        let (go_tx, go) = oneshot::channel();
        let (closed, _closed_rx) = oneshot::channel();
        *x.sse.lock().unwrap() = Some((go, closed));
        let r = x.send(Request::builder().uri("/api/m/hello/sse"), "").await;
        assert_eq!(r.status(), StatusCode::OK);
        let (mut body, mut buf) = (r.into_body(), Vec::new());
        assert_eq!(frame(&mut body, &mut buf).await, "event: hello.s\ndata: {\"step\":1}\n\n");
        go_tx.send(()).unwrap();
        assert_eq!(frame(&mut body, &mut buf).await, "event: hello.s\ndata: {\"step\":2}\n\n");
        assert!(body.frame().await.is_none());
        x.fin().await;
    }

    // Review Focus 6. Мутация: тело ответа модуля перекачивается отдельной задачей без отмены
    // → обрыв клиента до модуля не доходит, признак закрытия не приходит (тест висит).
    #[tokio::test]
    async fn proxy_sse_client_drop_closes_upstream() {
        let x = px().await;
        let (_go_tx, go) = oneshot::channel();
        let (closed, closed_rx) = oneshot::channel();
        *x.sse.lock().unwrap() = Some((go, closed));
        let r = x.send(Request::builder().uri("/api/m/hello/sse"), "").await;
        let (mut body, mut buf) = (r.into_body(), Vec::new());
        frame(&mut body, &mut buf).await;
        drop(body);
        closed_rx.await.expect("модуль не увидел закрытия");
        x.fin().await;
    }

    #[tokio::test]
    async fn proxy_socket_gone_is_503() {
        let x = px().await;
        std::fs::remove_file(x.m.sock("hello").unwrap()).unwrap();
        let (s, v) = x.call("GET", "/api/m/hello/x").await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("module_unavailable")), "{v}");
        assert_eq!(v["details"]["state"], "running", "{v}");
        x.fin().await;
    }

    /// Граница ожидания: без неё зависший туннель — вечный тест, а не красный.
    pub(crate) async fn soon<F: Future>(f: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(10), f).await.expect("не дождались")
    }

    /// API на порту, как в ядре: с допуском и плавной остановкой по `stop`.
    async fn listen(x: &Px) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<std::io::Result<()>>) {
        let gated = guarded(x.app.clone(), x.auth.clone(), x.m.clone());
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (stop, rx) = oneshot::channel::<()>();
        let served = tokio::spawn(async move {
            axum::serve(Clients(l), gated.into_make_service_with_connect_info::<Peer>())
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await
        });
        (addr, stop, served)
    }

    /// Рукопожатие вошедшей страницы с источника `origin` и сразу за ним — `early`.
    async fn shake(x: &Px, addr: SocketAddr, path: &str, origin: &str, early: &[u8]) -> TcpStream {
        let mut c = TcpStream::connect(addr).await.unwrap();
        let token = &x.token;
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nCookie: {COOKIE}={token}\r\nConnection: keep-alive, Upgrade\r\nUpgrade: WebSocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZQ==\r\n\r\n"
        );
        c.write_all(&[req.as_bytes(), early].concat()).await.unwrap();
        c
    }

    /// Строки до пустой включительно.
    pub(crate) async fn head(s: &mut (impl AsyncRead + Unpin)) -> Vec<String> {
        let mut b = Vec::new();
        while !b.ends_with(b"\r\n\r\n") {
            b.push(soon(s.read_u8()).await.expect("конец до пустой строки"));
        }
        String::from_utf8(b).unwrap().split("\r\n").map(str::to_owned).collect()
    }

    pub(crate) async fn reads(s: &mut (impl AsyncRead + Unpin), want: impl AsRef<[u8]>) {
        let want = want.as_ref();
        let mut b = vec![0; want.len()];
        soon(s.read_exact(&mut b)).await.unwrap();
        assert_eq!(b, want, "{}", String::from_utf8_lossy(&b));
    }

    /// Сокет `127.0.0.1:at`, принявший `127.0.0.1:from`: поля `/proc/net/tcp`.
    fn accepted(at: u16, from: u16) -> Vec<String> {
        let ends = [at, from].map(|port| format!("0100007F:{port:04X}"));
        let all = std::fs::read_to_string("/proc/net/tcp").unwrap();
        all.lines().map(|l| l.split_whitespace().map(str::to_owned).collect()).find(|f: &Vec<_>| f[1..3] == ends).unwrap()
    }

    fn hex(s: &str) -> usize {
        usize::from_str_radix(s, 16).unwrap()
    }

    /// Молчащее соединение со слушателем `addr` ядро проверит в пределах минуты.
    pub(crate) async fn checked(addr: SocketAddr) {
        let mut c = TcpStream::connect(addr).await.unwrap();
        stuck(&mut Box::pin(ends(&mut c))).await;
        let row = accepted(addr.port(), c.local_addr().unwrap().port());
        // Таймер 2 — keepalive; срок — в сотых секунды.
        let (timer, left) = row[5].split_once(':').unwrap();
        assert!(timer == "02" && (5000..=6000).contains(&hex(left)), "{row:?}");
    }

    /// Цель `l` приняла запрос и молчит, клиент ушёл, а от него осталось непрочитанное: соединение с целью
    /// кончается. `headers` — в каждый запрос.
    pub(crate) async fn abandoned(addr: SocketAddr, l: &UnixListener, path: &str, headers: &str) {
        for (start, own, rest) in [
            ("POST", "Content-Length: 1048576\r\n", None),
            ("POST", "Content-Length: 20971520\r\n", None),
            ("GET", "", Some("GET / HT")),
            ("GET", "Connection: Upgrade\r\nUpgrade: websocket\r\n", Some("early")),
        ] {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(format!("{start} {path} HTTP/1.1\r\n{headers}{own}\r\n{}", rest.unwrap_or_default()).as_bytes()).await.unwrap();
            let (mut t, _) = soon(l.accept()).await.unwrap();
            head(&mut t).await;
            loop {
                stuck(&mut Box::pin(async { drop(t.ready(Interest::PRIORITY).await) })).await;
                // Больше, чем hyper держит у себя: дальше он не читает. И меньше приёмного буфера: конец дойдёт.
                if rest.is_some() || hex(accepted(addr.port(), c.local_addr().unwrap().port())[4].split_once(':').unwrap().1) > 32 * 1024 {
                    break;
                }
                c.write_all(&[b'x'; 8 * 1024]).await.unwrap();
            }
            drop(c);
            assert!(soon(t.ready(Interest::PRIORITY)).await.unwrap().is_read_closed(), "{start} {own}");
        }
    }

    /// Кадр клиента с телом в `len` байт. Тело похоже на заголовки: сбившийся разбор примет его за кадры.
    fn frame_of(opcode: u8, len: usize) -> Vec<u8> {
        let mut f = vec![0x80 | opcode];
        match len {
            0..126 => f.push(0x80 | len as u8),
            126..65536 => {
                f.push(0x80 | 126);
                f.extend((len as u16).to_be_bytes());
            }
            _ => {
                f.push(0x80 | 127);
                f.extend((len as u64).to_be_bytes());
            }
        }
        f.extend([0x82; 4]);
        f.extend(std::iter::repeat_n(0x82, len));
        f
    }

    pub(crate) async fn ends(s: &mut (impl AsyncRead + Unpin)) {
        assert_eq!(soon(s.read(&mut [0; 16])).await.unwrap(), 0, "не конец");
    }

    /// Открытый туннель `hello`: клиент, модуль и то, что каждый из них увидел в рукопожатии.
    async fn opened(x: &Px, addr: SocketAddr, path: &str) -> (TcpStream, UnixStream, Vec<String>, Vec<String>) {
        let sock = x.m.sock("hello").unwrap();
        std::fs::remove_file(&sock).unwrap();
        let l = UnixListener::bind(&sock).unwrap();
        let mut c = shake(x, addr, path, &format!("http://{addr}"), &frame_of(2, 4)).await;
        let (mut m, _) = soon(l.accept()).await.unwrap();
        let req = head(&mut m).await;
        let resp = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                    Sec-WebSocket-Accept: x\r\nSet-Cookie: sid=evil\r\n\r\nвывод";
        m.write_all(resp.as_bytes()).await.unwrap();
        let resp = head(&mut c).await;
        // Байты, пришедшие одним куском с рукопожатием, не теряются.
        reads(&mut m, frame_of(2, 4)).await;
        reads(&mut c, "вывод").await;
        (c, m, req, resp)
    }

    pub(crate) fn has(h: &[String], line: &str) -> bool {
        h.iter().any(|l| l == line)
    }

    // Мутации: не ставить `Connection`/`Upgrade` заново модулю; клиенту; соединение с модулем без
    // `with_upgrades` → красный.
    #[tokio::test]
    async fn proxy_upgrade_tunnels_bytes_both_ways() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let (mut c, mut m, req, resp) = opened(&x, addr, "/api/m/hello/ws?cols=80").await;
        assert_eq!(req[0], "GET /api/m/hello/ws?cols=80 HTTP/1.1");
        for l in ["connection: upgrade", "upgrade: websocket", "sec-websocket-version: 13", "sec-websocket-key: dGhlIHNhbXBsZQ=="] {
            assert!(has(&req, l), "{l}: {req:?}");
        }
        assert!(has(&req, &format!("awgm-core-version: {}", crate::VERSION)), "{req:?}");
        assert_eq!(resp[0], "HTTP/1.1 101 Switching Protocols");
        for l in ["connection: upgrade", "upgrade: websocket", "sec-websocket-accept: x"] {
            assert!(has(&resp, l), "{l}: {resp:?}");
        }
        assert!(!resp.iter().any(|l| l.starts_with("set-cookie")), "{resp:?}");
        for i in 0..3 {
            c.write_all(format!("к модулю {i}").as_bytes()).await.unwrap();
            reads(&mut m, &format!("к модулю {i}")).await;
            m.write_all(format!("к клиенту {i}").as_bytes()).await.unwrap();
            reads(&mut c, &format!("к клиенту {i}")).await;
        }
        drop(c);
        ends(&mut m).await;
        x.fin().await;
    }

    // Мутация: `Upgrade` мимо `strip` → `Cookie` у модуля, красный.
    #[tokio::test]
    async fn proxy_upgrade_strips_credentials() {
        let x = px().await;
        let req = Request::builder()
            .uri("/api/m/hello/x")
            .header("Connection", "upgrade, X-Secret")
            .header("Upgrade", "websocket")
            .header("X-Secret", "1")
            .header("Cookie", "sid=1")
            .header("Authorization", "Basic eDp5");
        assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
        let h = x.seen.lock().unwrap()[0].2.clone();
        for gone in ["cookie", "authorization", "x-secret"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get_all("connection").iter().collect::<Vec<_>>(), ["upgrade"]);
        x.fin().await;
    }

    // Мутации: снять условие метода, версии, значения `Upgrade` или токена `Connection` → запрос у
    // модуля; `Connection` целиком, с учётом регистра или только первая строка → 400 на годный. Красный.
    #[tokio::test]
    async fn proxy_upgrade_non_websocket_refused() {
        let x = px().await;
        let (h10, h11) = (Version::HTTP_10, Version::HTTP_11);
        let cases: [(&str, &str, Version, &[&str], StatusCode); 11] = [
            ("GET", "h2c", h11, &["upgrade"], StatusCode::BAD_REQUEST),
            ("GET", "", h11, &["upgrade"], StatusCode::BAD_REQUEST),
            ("POST", "websocket", h11, &["upgrade"], StatusCode::BAD_REQUEST),
            ("GET", "websocket", h10, &["upgrade"], StatusCode::BAD_REQUEST),
            ("GET", "websocket", h11, &[], StatusCode::BAD_REQUEST),
            ("GET", "websocket", h11, &["keep-alive"], StatusCode::BAD_REQUEST),
            ("GET", "websocket", h11, &["x-upgrade, upgrades"], StatusCode::BAD_REQUEST),
            ("GET", "websocket", h11, &["upgrade"], StatusCode::OK),
            ("GET", "WebSocket", h11, &["Upgrade"], StatusCode::OK),
            ("GET", "websocket", h11, &["keep-alive , UPGRADE"], StatusCode::OK),
            ("GET", "websocket", h11, &["keep-alive", "x, upgrade"], StatusCode::OK),
        ];
        for (method, to, version, conn, want) in cases {
            let mut req = Request::builder().method(method).version(version).uri("/api/m/hello/ws").header("Upgrade", to);
            for c in conn {
                req = req.header("Connection", *c);
            }
            let r = x.send(req, "").await;
            assert_eq!(r.status(), want, "{method} {to:?} {version:?} {conn:?}");
            let b = r.into_body().collect().await.unwrap().to_bytes();
            let seen = std::mem::take(&mut *x.seen.lock().unwrap()).len();
            if want == StatusCode::OK {
                assert_eq!(seen, 1);
            } else {
                let v: Value = serde_json::from_slice(&b).unwrap();
                assert_eq!((v["code"].as_str(), seen), (Some("invalid_body"), 0));
            }
        }
        x.fin().await;
    }

    // Мутация: 101 клиенту при любом ответе модуля → красный.
    #[tokio::test]
    async fn proxy_upgrade_refusal_passes_status() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let mut c = shake(&x, addr, "/api/m/hello/err409", &format!("http://{addr}"), b"").await;
        let h = head(&mut c).await;
        assert_eq!(h[0], "HTTP/1.1 409 Conflict");
        assert!(has(&h, "x-content-type-options: nosniff"), "{h:?}");
        assert!(!h.iter().any(|l| l.starts_with("upgrade:")), "{h:?}");
        reads(&mut c, r#"{"code":"version_mismatch","message":"m"}"#).await;
        x.fin().await;
    }

    // Мутация: `Upgrade` — мимо проверки состояния → запрос у фейка на сокете `slow`, красный.
    #[tokio::test]
    async fn proxy_upgrade_not_running_503() {
        let x = px().await;
        for name in ["slow", "bad"] {
            let req = Request::builder().uri(format!("/api/m/{name}/ws")).header("Connection", "upgrade").header("Upgrade", "websocket");
            assert_eq!(x.send(req, "").await.status(), StatusCode::SERVICE_UNAVAILABLE, "{name}");
        }
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }

    // Мутация: без проверки источника в `guard::admit` → 200 от фейка, красный.
    #[tokio::test]
    async fn proxy_upgrade_foreign_origin_never_reaches_module() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let mut c = shake(&x, addr, "/api/m/hello/ws", "http://127.0.0.1:1", b"").await;
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 403 Forbidden");
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }

    /// Включены ли проверки, через сколько секунд молчания, как часто и сколько раз.
    fn keepalive_of(s: &TcpStream) -> [libc::c_int; 4] {
        [(libc::SOL_SOCKET, libc::SO_KEEPALIVE), (libc::IPPROTO_TCP, libc::TCP_KEEPIDLE), (libc::IPPROTO_TCP, libc::TCP_KEEPINTVL), (libc::IPPROTO_TCP, libc::TCP_KEEPCNT)].map(|(level, name)| {
            let mut v: libc::c_int = 0;
            let mut len = size_of_val(&v) as libc::socklen_t;
            // SAFETY: дескриптор открыт; `v` и `len` живут весь вызов, `len` — размер `v`.
            let rc = unsafe { libc::getsockopt(s.as_raw_fd(), level, name, (&raw mut v).cast(), &raw mut len) };
            assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
            v
        })
    }

    // Мутации: не ставить; любое из значений; панель — без `Watched` → красный.
    #[tokio::test]
    async fn proxy_clients_are_checked_by_keepalive() {
        assert_eq!(keepalive_of(&Watched::new(tcp_pair().await.1).into_inner()), [1, 60, 10, 3]);
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        checked(addr).await;
        x.fin().await;
    }

    // Мутации: hyper — сам сокет; не рвать брошенное соединение с модулем → красный.
    #[tokio::test]
    async fn proxy_client_gone_with_unread_closes_upstream() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let sock = x.m.sock("hello").unwrap();
        std::fs::remove_file(&sock).unwrap();
        let l = UnixListener::bind(&sock).unwrap();
        abandoned(addr, &l, "/api/m/hello/x", &format!("Host: {addr}\r\nOrigin: http://{addr}\r\nCookie: {COOKIE}={}\r\n", x.token)).await;
        x.fin().await;
    }

    // Мутация: не ставить `Transfer-Encoding` → тела у модуля нет, красный.
    #[tokio::test]
    async fn proxy_forwards_chunked_body_of_get() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        for method in ["GET", "HEAD"] {
            let mut c = TcpStream::connect(addr).await.unwrap();
            let req = format!("{method} /api/m/hello/x HTTP/1.1\r\nHost: {addr}\r\nCookie: {COOKIE}={}\r\nTransfer-Encoding: chunked\r\n\r\n3\r\none\r\n0\r\n\r\n", x.token);
            c.write_all(req.as_bytes()).await.unwrap();
            assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
            let (m, _, _, body) = x.seen.lock().unwrap().pop().unwrap();
            assert_eq!((m.as_str(), &body[..]), (method, &b"one"[..]));
        }
        x.fin().await;
    }

    // Открытый туннель плавную остановку HTTP не держит и её переживает; кончается он концом сокета
    // модуля — его процесс останавливают ядро и установщик. Мутация: туннель не закрывает клиента
    // после конца модуля → красный.
    #[tokio::test]
    async fn proxy_upgrade_tunnel_outlives_http_and_ends_with_module() {
        let x = px().await;
        let (addr, stop, served) = listen(&x).await;
        let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws?cols=80").await;
        stop.send(()).unwrap();
        soon(served).await.unwrap().unwrap();
        c.write_all(b"in").await.unwrap();
        reads(&mut m, "in").await;
        m.write_all(b"last").await.unwrap();
        drop(m);
        reads(&mut c, "last").await;
        ends(&mut c).await;
        x.fin().await;
    }

    /// Часы — сразу на `d` вперёд. Обмен через сокеты — на идущих: стоящие прыгали бы, не дождавшись его.
    pub(crate) async fn pass(d: Duration) {
        tokio::time::pause();
        tokio::time::advance(d).await;
        tokio::time::resume();
    }

    const MIN: Duration = Duration::from_secs(60);

    // B32. Клиент видит обрыв без кадра Close (в браузере 1006), модуль — конец. Мутация: туннель без аренды →
    // красный.
    #[tokio::test]
    async fn proxy_tunnel_closed_on_logout() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws").await;
        x.logout().await;
        ends(&mut c).await;
        ends(&mut m).await;
        x.fin().await;
    }

    // Мутации: тело без аренды; конец входа — как конец тела → красный.
    #[tokio::test]
    async fn proxy_stream_body_closed_on_logout() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let (_go_tx, go) = oneshot::channel();
        let (closed, closed_rx) = oneshot::channel();
        *x.sse.lock().unwrap() = Some((go, closed));
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(format!("GET /api/m/hello/sse HTTP/1.1\r\nHost: {addr}\r\nCookie: {COOKIE}={}\r\n\r\n", x.token).as_bytes()).await.unwrap();
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
        reads(&mut c, "21\r\nevent: hello.s\ndata: {\"step\":1}\n\n\r\n").await;
        x.logout().await;
        // Обрыв: завершающего куска нет, и недосланное не сойдёт за целое.
        ends(&mut c).await;
        soon(closed_rx).await.expect("модуль не увидел закрытия");
        x.fin().await;
    }

    // Решение 6 плана входа. Мутации: продлевать и на выводе; и на pong; и на ack; не продлевать вовсе → красный.
    #[tokio::test]
    async fn proxy_client_input_slides_session() {
        let x = px().await;
        x.auth.sessions.set_ttl(60 * MIN);
        let (addr, _stop, _served) = listen(&x).await;
        let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws").await;
        for _ in 0..12 {
            pass(10 * MIN).await;
            c.write_all(&frame_of(2, 1)).await.unwrap();
            reads(&mut m, frame_of(2, 1)).await;
        }
        for minutes in [10, 10, 10, 10, 10, 9] {
            pass(minutes * MIN).await;
            // Без человека: pong браузера и ack страницы на вывод.
            let ack = [&[0x81, 0x80 | 17, 0, 0, 0, 0][..], br#"{"t":"ack","n":1}"#].concat();
            for f in [frame_of(10, 0), ack] {
                c.write_all(&f).await.unwrap();
                reads(&mut m, f).await;
            }
            m.write_all(b"o").await.unwrap();
            reads(&mut c, "o").await;
        }
        pass(MIN).await;
        ends(&mut c).await;
        ends(&mut m).await;
        x.fin().await;
    }

    // Мутация: продлевать на каждый кадр → красный.
    #[tokio::test]
    async fn proxy_client_input_slides_at_most_once_a_minute() {
        let x = px().await;
        x.auth.sessions.set_ttl(60 * MIN);
        let (addr, _stop, _served) = listen(&x).await;
        let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws").await;
        pass(MIN / 2).await;
        c.write_all(&frame_of(2, 1)).await.unwrap();
        reads(&mut m, frame_of(2, 1)).await;
        pass(60 * MIN - MIN / 2).await;
        ends(&mut c).await;
        x.fin().await;
    }

    /// Сессия без ядра: она, её токен и вошедший по ней.
    fn entered(d: &TmpDir) -> (session::Sessions, String, Entry) {
        let (sessions, _) = session::Sessions::load(d.join("auth.json"), 60 * MIN, || 1);
        let token = sessions.create(Who { login: "admin".into(), method: session::Method::Router }, None);
        let Lookup::Live(lease) = sessions.lookup(&token) else { panic!("сессии нет") };
        (sessions, token, Entry::Session(lease))
    }

    // Начало кадра пришло вместе с рукопожатием. Мутация: не разбирать его → кадр не узнан, красный.
    #[tokio::test]
    async fn proxy_client_frame_split_by_handshake_slides_session() {
        let d = TmpDir::new("proxy");
        let (sessions, token, entry) = entered(&d);
        let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
        // Без первого байта такой кадр сошёл бы за служебный.
        let f = frame_of(2, 8);
        let head = Bytes::copy_from_slice(&f[..1]);
        let t = tokio::spawn(async move { tunnel((c, head), (m, Bytes::new()), &entry).await });
        reads(&mut m_far, &f[..1]).await;
        pass(30 * MIN).await;
        c_far.write_all(&f[1..]).await.unwrap();
        reads(&mut m_far, &f[1..]).await;
        pass(59 * MIN).await;
        assert!(sessions.peek(&token).is_some());
        pass(MIN).await;
        soon(t).await.unwrap();
    }

    // Мутации: ввод — и служебные кадры; и текстовые; и продолжение → красный.
    #[test]
    fn frames_only_binary_counts() {
        for opcode in [0, 1, 2, 8, 9, 10] {
            assert_eq!(Frames::default().input(&frame_of(opcode, 3)), opcode == 2, "{opcode}");
        }
    }

    // Кадр узнан на последнем байте заголовка, как бы ни пришли байты, и следующий — на своём месте. Мутации:
    // начало заголовка забывается между чтениями; длина 126 и 127 — сама по себе; порядок её байт; тело не
    // пропускается → красный.
    #[test]
    fn frames_header_split_by_byte_and_long_lengths() {
        for (len, header) in [(0, 6), (125, 6), (126, 8), (300, 8), (65_535, 8), (65_536, 14), (70_000, 14)] {
            for opcode in [2, 10] {
                let stream = [frame_of(opcode, len), frame_of(2, 0)].concat();
                let want = if opcode == 2 { vec![header, header + len + 6] } else { vec![header + len + 6] };
                let mut f = Frames::default();
                let at: Vec<usize> = (1..=stream.len()).filter(|n| f.input(&stream[n - 1..*n])).collect();
                assert_eq!(at, want, "{opcode} {len}");
            }
        }
    }

    // Мутация: смотреть только первый кадр чтения → красный.
    #[test]
    fn frames_two_in_one_read() {
        let (pong, data) = (frame_of(10, 2), frame_of(2, 2));
        for (read, want) in [([&pong[..], &data].concat(), true), ([&data[..], &pong].concat(), true), ([&pong[..], &pong].concat(), false)] {
            assert_eq!(Frames::default().input(&read), want);
        }
    }

    // Мутации: кадр без маски; неизвестный код — годные → красный.
    #[test]
    fn frames_after_a_bad_one_do_not_count() {
        for bad in [&[0x82, 0][..], &[0x83, 0x80, 0, 0, 0, 0], &[0x8b, 0x80, 0, 0, 0, 0]] {
            let mut f = Frames::default();
            assert!(!f.input(bad) && !f.input(&frame_of(2, 1)), "{bad:?}");
        }
    }

    // Мутация: аренда и у публичных путей → красный.
    #[tokio::test]
    async fn proxy_public_tunnel_outlives_logout() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/pub/ws").await;
        x.logout().await;
        for _ in 0..2 {
            c.write_all(b"in").await.unwrap();
            reads(&mut m, "in").await;
            m.write_all(b"out").await.unwrap();
            reads(&mut c, "out").await;
            pass(24 * 60 * MIN).await;
        }
        x.fin().await;
    }

    async fn tcp_pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (a, b) = tokio::join!(TcpStream::connect(l.local_addr().unwrap()), l.accept());
        (a.unwrap(), b.unwrap().0)
    }

    /// Пишет, пока сокет принимает: дальше буферы полны. Возврат — записанное.
    fn fill(mut write: impl FnMut(&[u8]) -> std::io::Result<usize>) -> Vec<u8> {
        let mut sent = Vec::new();
        loop {
            let chunk: Vec<u8> = (sent.len()..).take(8192).map(|i| (i % 251) as u8).collect();
            match write(&chunk) {
                Ok(n) => sent.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return sent,
                Err(e) => panic!("{e}"),
            }
        }
    }

    /// Туннель, который дошёл до ожидания и не кончился.
    pub(crate) async fn stuck(t: &mut (impl Future<Output = ()> + Unpin)) {
        tokio::select! {
            biased;
            () = t => panic!("туннель кончился раньше стороны"),
            () = async { for _ in 0..100 { yield_now().await } } => {}
        }
    }

    // RF 4: конец одной стороны закрывает обе, хотя другая открыта и молчит. Мутация: ждать конца
    // обеих → красный.
    #[tokio::test]
    async fn tunnel_returns_when_one_side_ends() {
        for client_ends in [false, true] {
            let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
            let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public));
            stuck(&mut t).await;
            if client_ends {
                c_far.write_all(b"last").await.unwrap();
                drop(c_far);
                soon(t).await;
                reads(&mut m_far, "last").await;
                ends(&mut m_far).await;
            } else {
                m_far.write_all(b"last").await.unwrap();
                drop(m_far);
                soon(t).await;
                reads(&mut c_far, "last").await;
                ends(&mut c_far).await;
            }
        }
    }

    // Клиент не читает, запись ему встала, непрочитанное модуля лежит — а модуль закрыл сокет.
    // Мутация: не следить за концом во время записи → туннель остаётся, красный.
    #[tokio::test]
    async fn tunnel_ends_with_module_while_client_does_not_read() {
        let ((mut c_far, c), (m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
        c.writable().await.unwrap();
        let before = fill(|b| c.try_write(b));
        let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public));
        m_far.writable().await.unwrap();
        fill(|b| m_far.try_write(b));
        stuck(&mut t).await;
        drop(m_far);
        soon(t).await;
        let mut got = Vec::new();
        soon(c_far.read_to_end(&mut got)).await.unwrap();
        assert_eq!(got[..before.len()], before);
    }

    // То же с другой стороны: модуль не читает, клиент ушёл. Мутация та же → красный.
    #[tokio::test]
    async fn tunnel_ends_with_client_while_module_does_not_read() {
        let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
        m.writable().await.unwrap();
        let before = fill(|b| m.try_write(b));
        let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public));
        c_far.write_all(&[b'x'; 16 * 1024]).await.unwrap();
        stuck(&mut t).await;
        drop(c_far);
        soon(t).await;
        let mut got = Vec::new();
        soon(m_far.read_to_end(&mut got)).await.unwrap();
        assert_eq!(got[..before.len()], before);
    }

    // Вход кончился раньше, чем туннель открылся: ввод модулю не идёт. Порядок ветвей `select!` случаен —
    // отсюда повторы. Мутация: внешний `select!` без `biased` → красный.
    #[tokio::test]
    async fn tunnel_gives_nothing_after_the_entry_ended() {
        let d = TmpDir::new("proxy");
        for _ in 0..64 {
            let (sessions, token, entry) = entered(&d);
            sessions.end(&token);
            let ((_c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
            soon(tunnel((c, Bytes::from(frame_of(2, 1))), (m, Bytes::new()), &entry)).await;
            ends(&mut m_far).await;
        }
    }

    // Никто не читает, обе записи встали — а вход кончился. Мутация: следить за входом только на чтении →
    // туннель остаётся, красный.
    #[tokio::test]
    async fn tunnel_ends_with_the_entry_while_nobody_reads() {
        let d = TmpDir::new("proxy");
        let (sessions, token, entry) = entered(&d);
        let ((c_far, c), (m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
        for w in [c.writable().await, m.writable().await, c_far.writable().await, m_far.writable().await] {
            w.unwrap();
        }
        fill(|b| c.try_write(b));
        fill(|b| m.try_write(b));
        let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &entry));
        fill(|b| c_far.try_write(b));
        fill(|b| m_far.try_write(b));
        stuck(&mut t).await;
        sessions.end(&token);
        soon(t).await;
    }

    // Модуль записал полный буфер и закрылся, а запись клиенту не встаёт (места у него больше):
    // дошло всё, хотя бюджет задачи кончается посреди остатка. Обёртка оставляет от него на заход
    // несколько единиц — чётно и нечётно, чтобы он кончился и на чтении, и на записи. Мутации: конец
    // раньше записи; `poll_fn` вместо `select!` (без оглядки на бюджет) → остаток обрезан, красный.
    #[tokio::test]
    async fn tunnel_gives_rest_of_closed_module_while_client_accepts() {
        for burn in [120, 121] {
            let (m_far, mut m) = UnixStream::pair().unwrap();
            m_far.writable().await.unwrap();
            let sent = fill(|b| m_far.try_write(b));
            assert!(sent.len() > 100 * 1024, "{}", sent.len());
            drop(m_far);
            let (mut far, mut near) = tokio::io::duplex(sent.len() * 2);
            let (mut mr, _mw) = m.split();
            {
                let mut p = std::pin::pin!(pump(Bytes::new(), &mut mr, &mut near, |_| ()));
                let starved = std::future::poll_fn(|cx| {
                    for _ in 0..burn {
                        if let Poll::Ready(unit) = coop::poll_proceed(cx) {
                            unit.made_progress();
                        }
                    }
                    p.as_mut().poll(cx)
                });
                soon(starved).await;
            }
            drop(near);
            let mut got = Vec::new();
            far.read_to_end(&mut got).await.unwrap();
            assert_eq!(got.len(), sent.len());
            assert_eq!(got, sent);
        }
    }

    // Модуль записал последнее и закрылся, пока клиент вводит: запись ввода падает, но последнее
    // доходит. Порядок половин у `select!` случаен — отсюда повторы. Мутация: отказ записи — сразу
    // конец туннеля → красный.
    #[tokio::test]
    async fn tunnel_gives_rest_of_closed_module_while_client_types() {
        for _ in 0..64 {
            let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
            c_far.write_all(b"in").await.unwrap();
            m_far.write_all(b"last").await.unwrap();
            drop(m_far);
            soon(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public)).await;
            reads(&mut c_far, "last").await;
        }
    }
}
