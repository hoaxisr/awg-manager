//! Прокси `/api/m/<имя>/*` к сокету модуля: метод, путь, строка запроса и
//! тело — без изменений; заголовки ядра и удостоверения клиента (`Cookie`, `Authorization`) модулю не
//! уходят; на публичных путях `Authorization` — его, а не панели, и доходит. Ответ и туннель вошедшего
//! кончаются вместе с его входом. Тела — потоком: SSE модуля доходит до клиента по событию, обрыв
//! клиента закрывает соединение с модулем. WebSocket после ответа 101 — туннель до конца любой
//! из сторон. Ответ модуля приходит на origin панели: куки он
//! не ставит, чужим origin (CORS) его не открывает, а HTML в нём не исполняется (`nosniff`,
//! CSP `sandbox`) — интерфейс модуля идёт только через подписанный канал `ui/`.

use std::io::{self, IoSlice};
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
use hyper::body::{Frame, Incoming, SizeHint};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, Interest, ReadBuf};
use tokio::net::{TcpStream, UnixStream, tcp, unix};
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::Modules;
use crate::conn::Slot;
use crate::guard::Entry;
use crate::http::ApiError;
use crate::log;
use crate::sys::sockopt;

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
    let slot = parts.extensions.remove::<Arc<Slot>>();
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
            match (c.downcast::<TokioIo<Watched>>(), m.downcast::<TokioIo<UnixStream>>()) {
                (Ok(c), Ok(m)) => tunnel((c.io.into_inner().into_inner(), c.read_buf), (m.io.into_inner(), m.read_buf), &entry).await,
                // Панель слушает TCP, модуль — unix-сокет: другого типа не бывает.
                _ => log::error("туннель WebSocket: соединение не того типа"),
            }
            // Место соединения — туннеля, до его конца.
            drop(slot);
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
        // Отказа у TCP-сокета с этими значениями не бывает.
        let _ = sockopt::set(s, level, name, value);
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
    mod fixtures;
    mod http;
    mod upgrade;
    mod sessions;
    mod tunnel;
    use sessions::*;
    pub(crate) use fixtures::*;
    use std::convert::Infallible;
    use std::net::SocketAddr;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use std::time::Duration;

    pub(crate) use awgm_devkit::soon;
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
    use crate::conn::tests::keepalive_of;
    use crate::conn::{Conns, Limits};
    use crate::http::router;
    use crate::module::{Boot, Paths, Registry, test_module};
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::sys::accept::Acceptor;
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

    pub(crate) struct Px {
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

    /// Ядро с сессией на час.
    async fn px_for_hour() -> Px {
        let x = px().await;
        x.auth.sessions.set_ttl(60 * MIN);
        x
    }

    /// Модули-скрипты: `hello` готов (`running`), `slow` не готов (`starting`), `bad` падает до
    /// готовности (`failed`); на сокете каждого — фейковый сервер модуля. У `hello` есть публичный путь.
    pub(crate) async fn px() -> Px {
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
        let access = crate::testutil::access(&w, &d);
        let auth = access.auth.clone();
        let token = auth.sessions.create(Who { login: "admin".into(), method: session::Method::Router }, None);
        let app = router(crate::testutil::app(&w, &d, t, m.clone(), access));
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

        pub(crate) async fn fin(self) {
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
}
