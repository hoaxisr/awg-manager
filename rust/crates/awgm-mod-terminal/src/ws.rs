//! API модуля за прокси ядра: соединение окна с сеансом — WebSocket `GET /api/m/terminal/ws` — и
//! `POST /api/m/terminal/close` (B17, B24–B29, B31).

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout};

use crate::pty::{Exit, Size};
use crate::session::{Attach, Gone, Hello, Hub, Link, Out, Refuse, until};

/// Шаг пинга (B27).
pub const PING_EVERY: Duration = Duration::from_secs(25);
/// Сколько ждать любого кадра после того, как пинг пора слать; столько же — ответа на свой Close (B25).
pub const PONG_BOUND: Duration = Duration::from_secs(10);
/// Предел входящего кадра и сообщения (B24).
pub const FRAME_MAX: usize = 1 << 20;

pub const WS_PATH: &str = "/api/m/terminal/ws";
pub const CLOSE_PATH: &str = "/api/m/terminal/close";

/// Коды закрытия (B25).
const DONE: u16 = 1000;
const STOPPING: u16 = 1001;
const BAD_MESSAGE: u16 = 1003;
const TOO_BIG: u16 = 1009;
const NOT_STARTED: u16 = 1011;
const TAKEN: u16 = 4001;
const CLOSED: u16 = 4002;
const BUSY: u16 = 4003;
const NO_LOGIN: u16 = 4004;

#[derive(Clone, Copy)]
pub struct Net {
    pub ping: Duration,
    pub pong: Duration,
}

/// Живые соединения: задача каждого держит получателя.
#[derive(Clone)]
pub struct Conns(Arc<watch::Sender<()>>);

impl Conns {
    /// Все задачи соединений вышли либо кончился срок.
    pub async fn drained(&self, bound: Duration) {
        let _ = timeout(bound, self.0.closed()).await;
    }
}

#[derive(Clone)]
struct St {
    hub: Hub,
    net: Net,
    conns: Conns,
}

pub fn router(hub: Hub, net: Net) -> (Router, Conns) {
    let conns = Conns(Arc::default());
    let app = Router::new()
        .route(WS_PATH, get(open))
        .route(CLOSE_PATH, post(close))
        .fallback(|| async { fail(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async { fail(Code::MethodNotAllowed, "метод не поддерживается") })
        .layer(middleware::from_fn(same_version))
        .with_state(St { hub, net, conns: conns.clone() });
    (app, conns)
}

/// Ответ-отказ в форме контракта (MODULES.md §0). Присланного в `message` нет (B33).
fn fail(code: Code, message: impl Into<String>) -> Response {
    // Статусы `Code::status` — из стандартного диапазона.
    let status = StatusCode::from_u16(code.status()).expect("статус Code годен");
    (status, Json(ErrorBody::new(code, message))).into_response()
}

/// B31: версия ядра в заголовке прокси — только своя; нет заголовка — тоже несовпадение.
async fn same_version(req: Request, next: Next) -> Response {
    let got = req.headers().get(HEADER_CORE_VERSION).and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        return fail(Code::VersionMismatch, format!("версия ядра {}, модуля {VERSION}", got.unwrap_or("не указана")));
    }
    next.run(req).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseIn {
    sid: String,
    client: String,
}

/// B17. `Content-Type` — любой: `sendBeacon` шлёт строку как `text/plain`.
async fn close(State(st): State<St>, body: Result<Bytes, BytesRejection>) -> Response {
    let Some(CloseIn { sid, client }) = body.ok().and_then(|b| serde_json::from_slice(&b).ok()) else {
        return fail(Code::InvalidBody, r#"тело — {"sid":"…","client":"…"}"#);
    };
    st.hub.close(&sid, &client).await;
    StatusCode::NO_CONTENT.into_response()
}

/// Параметры соединения. `None` — негодный `client`; прочее негодное — как отсутствующее. Все годные
/// значения обходятся без %-кодирования.
fn attach(query: &str) -> Option<Attach> {
    let get = |name| query.split('&').find_map(|p| p.split_once('=').filter(|(k, _)| *k == name)).map(|(_, v)| v);
    let client = get("client")?;
    if !(8..=64).contains(&client.len()) || !client.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
        return None;
    }
    let side = |name| get(name)?.parse().ok();
    Some(Attach {
        client: client.to_owned(),
        sid: get("sid").map(str::to_owned),
        have: get("have").and_then(|n| n.parse().ok()),
        size: side("cols").zip(side("rows")).and_then(|(c, r)| Size::new(c, r)).unwrap_or(Size::DEFAULT),
        takeover: get("takeover") == Some("1"),
    })
}

async fn open(State(st): State<St>, RawQuery(query): RawQuery, up: Result<WebSocketUpgrade, WebSocketUpgradeRejection>) -> Response {
    let Some(attach) = attach(query.as_deref().unwrap_or_default()) else {
        return fail(Code::InvalidBody, "client — 8…64 символа A-Z, a-z, 0-9, _ и -");
    };
    let up = match up {
        Ok(up) => up,
        Err(e) => return fail(Code::InvalidBody, e.body_text()),
    };
    // Со счёта соединение снимается вместе с задачей — и когда рукопожатие не кончилось.
    let live = st.conns.0.subscribe();
    up.max_frame_size(FRAME_MAX)
        .max_message_size(FRAME_MAX)
        // По умолчанию 128 КиБ, и столько же обнуляется на каждое чтение.
        .read_buffer_size(4096)
        .on_upgrade(move |socket| async move {
            serve(st.hub, st.net, attach, socket).await;
            drop(live);
        })
}

type Tx = SplitSink<WebSocket, Message>;
type Rx = SplitStream<WebSocket>;

/// Соединение от рукопожатия до закрытия сокета.
async fn serve(hub: Hub, net: Net, a: Attach, socket: WebSocket) {
    let (mut tx, mut rx) = socket.split();
    // До какого байта вывод отправлен этому соединению.
    let mut sent = 0;
    let code = match hub.attach(a).await {
        // `Link` снят до закрытия: сеанс ответа клиента на Close не ждёт.
        Ok(link) => talk(link, net, &mut tx, &mut rx, &mut sent).await,
        Err(Refuse::NoLogin) => Some(NO_LOGIN),
        Err(Refuse::Busy) => Some(BUSY),
        Err(Refuse::Stopping) => Some(STOPPING),
        Err(Refuse::Spawn(_)) => Some(NOT_STARTED),
    };
    let Some(code) = code else { return };
    // Сокет — только после ответного Close: раньше хвост вывода мог бы не дойти (MODULES.md §4). Чтение
    // идёт и пока Close не ушёл: клиент может не читать, не дописав своё.
    let mut bye = pin!(tx.send(Message::Close(Some(CloseFrame { code, reason: "".into() }))));
    let (mut said, mut open) = (false, true);
    // Пока окно дочитывает хвост, срок сдвигает каждое новое подтверждение; отправленное конечно, поэтому
    // конечно и ожидание.
    let (mut acked, mut end) = (0, Instant::now() + net.pong);
    while !said || open {
        tokio::select! {
            // Срок — первым: поток кадров его не задерживает.
            biased;
            () = sleep_until(end) => return,
            _ = &mut bye, if !said => said = true,
            m = rx.next(), if open => match m {
                Some(Ok(Message::Text(t))) => {
                    if let Ok(In::Ack { n }) = serde_json::from_str(&t) && acked < n && n <= sent {
                        acked = n;
                        end = Instant::now() + net.pong;
                    }
                }
                Some(Ok(_)) => {}
                _ => open = false,
            },
        }
    }
}

/// Обмен до конца соединения; результат — код закрытия, `None` — закрывать нечего: клиент пропал.
/// Запись кадра, чтение, конец сеанса и сроки ждут независимо: вставшая запись остальных не держит.
async fn talk(mut link: Link, net: Net, tx: &mut Tx, rx: &mut Rx, sent: &mut u64) -> Option<u16> {
    *sent = link.hello.from;
    let mut ping_at = Instant::now() + net.ping;
    // Когда считать клиента пропавшим; срок снимает любой кадр (B27).
    let mut pong_at = None;
    let mut ping = false;
    // Кадр записан не весь; следующий — после него.
    let mut writing = true;
    let (mut more, mut held, mut exited) = (true, true, false);
    tx.feed(hello(&link.hello)).await.ok()?;
    loop {
        if !writing && exited {
            return Some(DONE);
        }
        if !writing && ping {
            ping = false;
            writing = true;
            tx.feed(Message::Ping(Bytes::new())).await.ok()?;
        }
        tokio::select! {
            // Конец сеанса — первым: поток кадров его не задерживает. Пришедший кадр важнее срока,
            // вышедшего одновременно с ним.
            biased;
            why = &mut link.gone, if held => match why {
                Ok(Gone::TakenOver) => return Some(TAKEN),
                Ok(Gone::Closed) => return Some(CLOSED),
                Ok(Gone::Stopping) => return Some(STOPPING),
                // Сеанс кончился сам: дописать `out` до `Out::Exit`.
                Err(_) => held = false,
            },
            m = rx.next() => {
                pong_at = None;
                if let Err(code) = incoming(&link, m) {
                    return code;
                }
            }
            () = until(pong_at) => return None,
            () = sleep_until(ping_at) => {
                ping = true;
                pong_at = pong_at.or(Some(ping_at + net.pong));
                ping_at += net.ping;
            }
            done = tx.flush(), if writing => {
                done.ok()?;
                writing = false;
            }
            out = link.out.recv(), if more && !writing => {
                let frame = match out {
                    Some(Out::Bytes(b)) => {
                        *sent += b.len() as u64;
                        Message::Binary(b)
                    }
                    Some(Out::Exit(e)) => {
                        exited = true;
                        exit(e)
                    }
                    // Причину даст `gone`.
                    None => {
                        more = false;
                        continue;
                    }
                };
                writing = true;
                // Прежний кадр ушёл весь, поэтому этот принимается сразу.
                tx.feed(frame).await.ok()?;
            }
        }
    }
}

/// Текстовый кадр страницы (B24).
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum In {
    /// Страница без размера шлёт `null`: негодный размер — не негодное сообщение (B11).
    Resize { cols: Value, rows: Value },
    Ack { n: u64 },
}

/// Кадр страницы (B24); `Err` — конец соединения, как у `talk`.
fn incoming(link: &Link, m: Option<Result<Message, axum::Error>>) -> Result<(), Option<u16>> {
    match m {
        Some(Ok(Message::Binary(b))) => link.input(b).then_some(()).ok_or(Some(TOO_BIG)),
        Some(Ok(Message::Text(t))) => match serde_json::from_str(&t) {
            Ok(In::Resize { cols, rows }) => {
                let side = |v: Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
                if let Some(size) = side(cols).zip(side(rows)).and_then(|(c, r)| Size::new(c, r)) {
                    link.resize(size);
                }
                Ok(())
            }
            Ok(In::Ack { n }) => link.ack(n).then_some(()).ok_or(Some(BAD_MESSAGE)),
            Err(_) => Err(Some(BAD_MESSAGE)),
        },
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => Ok(()),
        // Клиент закрыл сам: ответный Close с его кодом уйдёт при чтении, наш уже не примут.
        Some(Ok(Message::Close(_))) => Err(Some(DONE)),
        Some(Err(e)) => match e.into_inner().downcast_ref() {
            Some(tungstenite::Error::Capacity(_)) => Err(Some(TOO_BIG)),
            _ => Err(None),
        },
        None => Err(None),
    }
}

fn hello(h: &Hello) -> Message {
    let mut v = json!({"t": "hello", "sid": h.sid, "from": h.from, "to": h.to, "reset": h.reset});
    if h.reset {
        v["pre"] = json!(h.pre);
    }
    Message::text(v.to_string())
}

fn exit(e: Exit) -> Message {
    let v = match e {
        Exit::Code(n) => json!({"t": "exit", "code": n}),
        Exit::Signal(n) => json!({"t": "exit", "signal": n}),
    };
    Message::text(v.to_string())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    use awgm_devkit::TmpDir;
    use hyper_util::rt::TokioIo;
    use hyper_util::service::TowerToHyperService;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex};
    use tokio::time::{advance, sleep};
    use tokio_tungstenite::tungstenite::Message as Msg;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame as Bye;
    use tokio_tungstenite::{WebSocketStream, client_async};

    use crate::pty::tests::{from_child, line, to_child, within};
    use crate::session::tests::{EVAL, Pair, bytes, dead, sh};
    use crate::session::{Cfg, INPUT_MAX};

    const SEC: Duration = Duration::from_secs(1);
    const HOUR: Duration = Duration::from_secs(3600);
    const NET: Net = Net { ping: PING_EVERY, pong: PONG_BOUND };
    const A: &str = "client=client-A";
    const B: &str = "client=client-B";

    /// Модуль за каналом в памяти: сервер HTTP — как у `axum::serve`.
    struct Srv {
        app: Router,
        conns: Conns,
    }

    impl Srv {
        fn new(hub: &Hub) -> Srv {
            let (app, conns) = router(hub.clone(), NET);
            Srv { app, conns }
        }

        fn host(&self, s: impl AsyncRead + AsyncWrite + Unpin + Send + 'static) {
            let app = TowerToHyperService::new(self.app.clone());
            tokio::spawn(hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), app).with_upgrades());
        }

        fn dial(&self, buf: usize) -> DuplexStream {
            let (ours, theirs) = duplex(buf);
            self.host(theirs);
            ours
        }

        async fn open(&self, query: &str) -> Win<DuplexStream> {
            Win::new(self.dial(64 << 10), query).await
        }

        /// Код, с которым модуль закрыл соединение, не открыв сеанса.
        async fn refused(&self, query: &str) -> u16 {
            let mut w = Win::raw(self.dial(64 << 10), query).await;
            let code = w.code().await;
            assert_eq!(w.texts, [] as [Value; 0]);
            code
        }

        /// Запрос с готовой головой; ответ — статус и тело.
        async fn http(&self, head: &str, body: &str) -> (u16, String) {
            let mut s = self.dial(64 << 10);
            s.write_all(format!("{head}\r\nhost: t\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            let mut got = String::new();
            loop {
                let mut buf = [0; 4096];
                let n = within("ответ", s.read(&mut buf)).await.unwrap();
                assert!(n > 0, "{got}");
                got.push_str(std::str::from_utf8(&buf[..n]).unwrap());
                let Some((head, body)) = got.split_once("\r\n\r\n") else { continue };
                let len = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |n| n.parse().unwrap());
                if body.len() == len {
                    return (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_owned());
                }
            }
        }

        async fn close(&self, sid: &str, client: &str, kind: &str) -> (u16, String) {
            self.http(&format!("POST {CLOSE_PATH} HTTP/1.1\r\n{}{kind}", ours()), &json!({"sid": sid, "client": client}).to_string()).await
        }
    }

    /// Заголовок ядра; дальше в голове — следующая строка.
    fn ours() -> String {
        format!("{HEADER_CORE_VERSION}: {VERSION}\r\n")
    }

    const UPGRADE: &str = "connection: upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==";

    /// Окно.
    pub struct Win<S> {
        pub ws: WebSocketStream<S>,
        /// Текстовые кадры по порядку.
        pub texts: Vec<Value>,
        pub got: Vec<u8>,
    }

    impl<S: AsyncRead + AsyncWrite + Unpin> Win<S> {
        pub async fn raw(s: S, query: &str) -> Win<S> {
            let mut req = format!("ws://t{WS_PATH}?{query}").into_client_request().unwrap();
            req.headers_mut().insert(HEADER_CORE_VERSION.to_ascii_lowercase().parse::<axum::http::HeaderName>().unwrap(), VERSION.parse().unwrap());
            let (ws, _) = within("рукопожатие", client_async(req, s)).await.unwrap();
            Win { ws, texts: Vec::new(), got: Vec::new() }
        }

        /// Соединение, получившее `hello` — первым кадром.
        pub async fn new(s: S, query: &str) -> Win<S> {
            let mut w = Win::raw(s, query).await;
            assert!(w.next().await.is_some_and(|m| m.is_text()));
            assert_eq!(w.hello()["t"], "hello");
            w
        }

        fn hello(&self) -> &Value {
            &self.texts[0]
        }

        pub fn sid(&self) -> String {
            self.hello()["sid"].as_str().unwrap().to_owned()
        }

        /// Очередной кадр; `None` — сокет закрыт.
        pub async fn next(&mut self) -> Option<Msg> {
            let seen = String::from_utf8_lossy(&self.got[self.got.len().saturating_sub(100)..]).into_owned();
            let m = within(&format!("кадр после {seen:?} {:?}", self.texts), self.ws.next()).await?.ok()?;
            match &m {
                Msg::Text(t) => self.texts.push(serde_json::from_str(t).unwrap()),
                Msg::Binary(b) => self.got.extend_from_slice(b),
                _ => {}
            }
            Some(m)
        }

        async fn until(&mut self, what: &str) {
            while !self.got.windows(what.len()).any(|w| w == what.as_bytes()) {
                let m = self.next().await;
                assert!(matches!(m, Some(Msg::Binary(_))), "{what:?}: {m:?}");
            }
        }

        /// До кода закрытия; ответный Close уходит, соединение закрыто.
        pub async fn code(&mut self) -> u16 {
            within("закрытие", async {
                let code = loop {
                    match self.next().await {
                        Some(Msg::Close(Some(c))) => break c.code.into(),
                        Some(Msg::Close(None)) | None => panic!("закрыто без кода: {:?}", self.texts),
                        // Пинг идёт и у соединения, которое не закроется.
                        Some(_) => {}
                    }
                };
                assert_eq!(self.next().await, None);
                code
            })
            .await
        }

        async fn say(&mut self, text: impl Into<Vec<u8>>) {
            within("отправка", self.ws.send(Msg::binary(text.into()))).await.unwrap();
        }

        async fn text(&mut self, text: impl Into<String>) {
            within("отправка", self.ws.send(Msg::text(text.into()))).await.unwrap();
        }

        /// Кадр, который модуль может не дочитать, и код закрытия.
        async fn flood(&mut self, size: usize) -> u16 {
            let (mut tx, mut rx) = (&mut self.ws).split();
            let code = async {
                while let Some(Ok(m)) = rx.next().await {
                    if let Msg::Close(Some(c)) = m {
                        return u16::from(c.code);
                    }
                }
                panic!("закрыто без кода");
            };
            let (_, code) = within("закрытие", async { tokio::join!(tx.send(Msg::binary(vec![b'.'; size])), code) }).await;
            code
        }
    }

    /// Соединение прежнего окна ещё держит сеанс.
    async fn busy(s: &Srv) -> bool {
        let mut w = Win::raw(s.dial(64 << 10), B).await;
        let Some(m) = w.next().await else { panic!() };
        match m {
            Msg::Close(Some(c)) => {
                assert_eq!(u16::from(c.code), BUSY);
                true
            }
            _ => false,
        }
    }

    // Мутации: `pre` и при продолжении; `hello` не первым → красный.
    #[tokio::test]
    async fn ws_hello_then_bytes_b24() {
        let (hub, _p, _k) = sh("stty raw -echo; echo R; while read -r x; do echo \"<$x>\"; done");
        let mut a = Srv::new(&hub).open(A).await;
        let sid = a.sid();
        assert!(sid.len() == 32 && sid.bytes().all(|b| b.is_ascii_hexdigit()), "{sid}");
        assert_eq!(a.hello(), &json!({"t": "hello", "sid": sid, "from": 0, "to": 0, "reset": true, "pre": "\u{1b}[0m"}));
        a.until("R\n").await;
        a.say("привет\n").await;
        a.until("<привет>\n").await;
        assert_eq!(a.got, "R\n<привет>\n".as_bytes());
        assert_eq!(a.texts.len(), 1);
    }

    // Мутации: `have` не читается; `sid` не читается; `to` не шлётся → красный.
    #[tokio::test]
    async fn ws_resume_query_b20() {
        let (hub, _p, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        let mut a = s.open(A).await;
        a.until("R\n").await;
        a.say("echo 0123456789\n").await;
        a.until("9\n").await;
        let sid = a.sid();
        let mut b = s.open(&format!("{A}&sid={sid}&have=5&cols=80&rows=24&takeover=0")).await;
        assert_eq!(b.hello(), &json!({"t": "hello", "sid": sid, "from": 5, "to": 13, "reset": false}));
        b.until("9\n").await;
        assert_eq!(b.got, b"3456789\n");
    }

    // Негодный размер: в адресе — 80×24, в `resize` — прежний. Мутации: размер из адреса не читается;
    // `resize` не доходит; негодный — 1003; негодный — 80×24 → красный.
    #[tokio::test]
    async fn ws_resize_frame_b11() {
        let (hub, _p, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        for (query, want) in [("cols=1&rows=20", "24 80"), ("cols=90", "24 80"), ("cols=90&rows=x", "24 80"), ("cols=90&rows=20", "20 90")] {
            let mut a = s.open(&format!("{A}&{query}")).await;
            a.until("R\n").await;
            // Прежний вывод приходит снова: ответ узнаётся по запросу.
            a.say(format!("echo \"{query}: $(stty size).\"\n")).await;
            a.until(&format!("{query}: {want}.")).await;
        }
        let mut a = s.open(A).await;
        a.text(r#"{"t":"resize","cols":100,"rows":30}"#).await;
        for bad in [r#"{"cols":1,"rows":31}"#, r#"{"cols":100,"rows":201}"#, r#"{"cols":null,"rows":null}"#, r#"{"cols":-5,"rows":1e9}"#] {
            a.text(bad.replacen('{', r#"{"t":"resize","#, 1)).await;
        }
        a.say("echo \"<$(stty size)>\"\n").await;
        a.until("<30 100>").await;
    }

    // Соединение закрыто, сеанс жив. Мутации: неизвестный `t` пропускается; негодный JSON
    // пропускается; 1003 на любой `ack` вне диапазона; ответ `ack` не смотрят → красный.
    #[tokio::test]
    async fn ws_bad_frames_close_1003() {
        let (hub, pids, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        let mut a = s.open(A).await;
        a.until("R\n").await;
        let sid = a.sid();
        for bad in [r#"{"t":"x"}"#, "не JSON", r#"{"n":1}"#, r#"{"t":"ack"}"#, r#"{"t":"ack","n":1000000}"#] {
            let mut w = s.open(A).await;
            w.text(bad).await;
            assert_eq!(w.code().await, BAD_MESSAGE, "{bad}");
        }
        let mut a = s.open(A).await;
        assert_eq!(a.sid(), sid);
        a.until("R\n").await;
        for n in [2, 1, 0, 2] {
            a.text(format!(r#"{{"t":"ack","n":{n}}}"#)).await;
        }
        a.say("echo цел\n").await;
        a.until("цел").await;
        assert!(!dead(pids.only()));
    }

    // `ack` доходит до сеанса: без него вывод встал бы на 256 КиБ (B26). Мутация: `ack` только
    // проверяется → красный.
    #[tokio::test]
    async fn ws_ack_moves_window_b26() {
        let (hub, _p, _k) = sh(EVAL);
        let mut a = Srv::new(&hub).open(A).await;
        a.until("R\n").await;
        a.say("head -c 600000 /dev/zero; echo E\n").await;
        while !a.got.ends_with(b"E\n") {
            // Пинг вместо вывода — вывод встал.
            assert!(a.next().await.is_some_and(|m| m.is_binary()));
            let n = a.got.len();
            a.text(format!(r#"{{"t":"ack","n":{n}}}"#)).await;
        }
        assert_eq!(a.got.len(), 2 + 600_000 + 2);
    }

    // Кадр ровно в предел проходит; больше — 1009, как и полная очередь ввода; сеанс жив. Мутации:
    // предел кадра на байт меньше; ошибка чтения — молча; ответ `input` не смотрят → красный.
    #[tokio::test]
    async fn ws_frame_over_1mib_closes_1009() {
        let d = TmpDir::new("ws-big");
        let f = d.join("f");
        let _say = to_child(&f);
        let (hub, pids, _k) = sh(&format!("stty raw -echo; echo R; echo \"<$(head -c {FRAME_MAX} | wc -c)>\"; read x <{}", f.display()));
        let s = Srv::new(&hub);
        let mut a = s.open(A).await;
        a.until("R").await;
        a.say(vec![b'.'; FRAME_MAX]).await;
        a.until(&format!("{FRAME_MAX}>")).await;
        assert_eq!(a.flood(FRAME_MAX + 1).await, TOO_BIG);
        let mut b = s.open(A).await;
        assert_eq!(b.sid(), a.sid());
        let part = INPUT_MAX / 5 * 3;
        b.say(vec![b'.'; part]).await;
        assert_eq!(b.flood(part).await, TOO_BIG);
        assert!(!dead(pids.only()));
    }

    /// Начало двоичного кадра с маской и длиной 1 МиБ + 1; тела нет.
    fn too_big() -> Vec<u8> {
        let mut head = vec![0x82, 0xff];
        head.extend((FRAME_MAX as u64 + 1).to_be_bytes());
        head.extend([0; 4]);
        head
    }

    // Предел — до приёма целого: память роутера не занята тем, что будет отвергнуто. Кадр известен по
    // заголовку, сообщение из частей — по уже пришедшим. Мутации: без `max_frame_size`; без
    // `max_message_size` → красный.
    #[tokio::test]
    async fn ws_limit_holds_before_end() {
        use tokio_tungstenite::tungstenite::protocol::frame::Frame;
        use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
        let (hub, _p, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        let mut a = s.open(A).await;
        a.ws.get_mut().write_all(&too_big()).await.unwrap();
        assert_eq!(a.code().await, TOO_BIG);

        let mut b = s.open(A).await;
        let half = vec![b'.'; FRAME_MAX / 2 + 1];
        for op in [Data::Binary, Data::Continue] {
            // Последней части не будет; эту модуль может не дочитать.
            let _ = b.ws.send(Msg::Frame(Frame::message(half.clone(), OpCode::Data(op), false))).await;
        }
        assert_eq!(b.code().await, TOO_BIG);
    }

    // Мутации: коды — по одному; `takeover` не читается; `exit` не шлётся → красный.
    #[tokio::test]
    async fn ws_close_codes_b25() {
        let (hub, pids, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        let mut a = s.open(A).await;
        assert_eq!(s.refused(B).await, BUSY);
        assert_eq!(s.refused(&format!("{B}&takeover=0")).await, BUSY);
        let mut b = s.open(&format!("{B}&takeover=1")).await;
        assert_eq!(a.code().await, TAKEN);
        let mut c = s.open(B).await;
        assert_eq!(b.code().await, TAKEN);
        assert_eq!((a.sid(), b.sid()), (c.sid(), c.sid()));
        let sid = c.sid();
        assert_eq!(s.close(&sid, "client-B", "x: y").await.0, 204);
        assert_eq!(c.code().await, CLOSED);
        assert!(dead(pids.only()));

        for (say, exit) in [("exit 0\n", json!({"t": "exit", "code": 0})), ("kill -9 $$\n", json!({"t": "exit", "signal": 9}))] {
            let mut d = s.open(A).await;
            d.until("R").await;
            d.say(say).await;
            assert_eq!(d.code().await, DONE);
            assert_eq!(d.texts[1..], [exit]);
        }

        let mut e = s.open(A).await;
        let (code, ()) = tokio::join!(e.code(), hub.shutdown());
        assert_eq!(code, STOPPING);
        assert_eq!(s.refused(A).await, STOPPING);

        assert_eq!(Srv::new(&Hub::spawn(Cfg::login(&[]))).refused(A).await, NO_LOGIN);
        let broken = Cfg { open: Box::new(|_| Err(Refuse::Spawn("нет памяти".into()))), idle: HOUR, hup: SEC };
        assert_eq!(Srv::new(&Hub::spawn(broken)).refused(A).await, NOT_STARTED);
    }

    // Мутации: без пинга; шаг вдвое больше → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_keepalive_pings_b27() {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let t = Instant::now();
        let mut a = s.open(A).await;
        let _far = p.far();
        for i in 1..=3 {
            assert!(matches!(a.next().await, Some(Msg::Ping(_))));
            assert_eq!(t.elapsed().as_secs(), i * PING_EVERY.as_secs());
        }
        // Ответ на третий уходит здесь.
        a.ws.flush().await.unwrap();
        sleep(PONG_BOUND + SEC).await;
        assert!(busy(&s).await);
    }

    // Перехват и кадр готовы разом: владелец сеанса в очереди рантайма раньше задачи соединения. Кадр
    // негодный — по коду видно, что взято первым. Мутация: чтение раньше `gone` → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_takeover_beats_arrived_frame() {
        let mut p = Pair::new();
        let mut a = Srv::new(&p.hub).open(A).await;
        let _far = p.far();
        let (b, ()) = tokio::join!(p.hub.attach(attach(&format!("{B}&takeover=1")).unwrap()), a.text("{"));
        assert!(b.is_ok());
        assert_eq!(a.code().await, TAKEN);
    }

    // Клиент пропал. Мутации: без срока; срок вдвое больше; `hangup` по таймеру → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_missed_pong_drops_link_keeps_session() {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let mut a = s.open(A).await;
        let _far = p.far();
        sleep(PING_EVERY + PONG_BOUND - SEC).await;
        assert!(busy(&s).await);
        sleep(2 * SEC).await;
        s.conns.drained(HOUR).await;
        assert!(!dead(p.pids.only()));
        assert!(matches!(a.next().await, Some(Msg::Ping(_))));
        assert_eq!(a.next().await, None);
        let b = s.open(&format!("{A}&sid={}&have=0", a.sid())).await;
        assert_eq!((b.sid(), &b.hello()["reset"]), (a.sid(), &json!(false)));
    }

    // Клиент перестал читать, а вывод идёт. Мутации: запись кадра вне `select`; срок — от отправки
    // пинга, а не от его времени → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_stalled_client_dropped_and_takeover_works() {
        for takeover in [false, true] {
            let mut p = Pair::new();
            let s = Srv::new(&p.hub);
            let mut a = Win::new(s.dial(1024), A).await;
            let mut far = p.far();
            let writer = tokio::spawn(async move { far.write_all(&bytes(1 << 20)).await.map(|()| far) });
            if takeover {
                sleep(SEC).await;
                let t = Instant::now();
                let b = within("второе окно", s.open(&format!("{B}&takeover=1"))).await;
                assert!(t.elapsed() < SEC && b.sid() == a.sid());
                drop(b);
                // Прежнее не читает и закрытия: срок — и ему.
                s.conns.drained(HOUR).await;
                assert!(t.elapsed() < PONG_BOUND + SEC, "{:?}", t.elapsed());
            } else {
                sleep(PING_EVERY + PONG_BOUND - SEC).await;
                assert!(busy(&s).await);
                assert!(!writer.is_finished());
                sleep(2 * SEC).await;
                assert!(!busy(&s).await);
                while a.next().await.is_some() {}
            }
            assert!(!dead(p.pids.only()));
            writer.abort();
        }
    }

    // Клиент шлёт только `ack`: пингов он не прочёл и на них не ответил. Мутация: считать только
    // pong → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_any_frame_counts_as_alive() {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let mut a = s.open(A).await;
        let _far = p.far();
        sleep(SEC).await;
        for _ in 0..3 {
            sleep(PING_EVERY).await;
            a.text(r#"{"t":"ack","n":0}"#).await;
        }
        sleep(PONG_BOUND).await;
        assert!(busy(&s).await);
    }

    // Кадр пришёл, и срок вышел, пока модуль не работал, — клиент жив. Сокет, а не канал в памяти: о
    // кадре и о сроке задача соединения узнаёт сразу обо всём. Мутация: `select` без `biased` → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_arrived_frame_beats_deadline() {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        s.host(theirs);
        let mut a = Win::new(ours, A).await;
        let _far = p.far();
        for i in 0..20 {
            // Пинг ушёл — срок идёт.
            assert!(matches!(a.next().await, Some(Msg::Ping(_))), "{i}");
            // Уступает `advance` уже после перевода часов.
            a.ws.send(Msg::text(r#"{"t":"ack","n":0}"#)).await.unwrap();
            advance(PONG_BOUND + Duration::from_millis(1)).await;
        }
        assert!(busy(&s).await);
    }

    // I1. Мутации: без срока; не ждать ответного Close; срок — только на запись → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_waits_peer_close_bounded() {
        for answers in [false, true] {
            let mut p = Pair::new();
            let s = Srv::new(&p.hub);
            let mut a = s.open(A).await;
            let _far = p.far();
            let sid = a.sid();
            let t = Instant::now();
            let gone = async {
                if answers {
                    assert_eq!(a.code().await, CLOSED);
                }
                s.conns.drained(HOUR).await;
                t.elapsed()
            };
            let ((), took) = tokio::join!(p.hub.close(&sid, "client-A"), gone);
            let want = if answers { Duration::ZERO..SEC } else { PONG_BOUND..PONG_BOUND + SEC };
            assert!(want.contains(&took), "{answers} {took:?}");
        }
    }

    // Окно дочитывает хвост: срок ответа сдвигает только новое подтверждение отправленного. Мутации: срок
    // не сдвигается; сдвигает любой кадр; `acked` не помнится; `sent` не сверяется; без `from` → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_peer_close_wait_follows_acks_b25() {
        const FROM: u64 = 5000;
        let ack = |n: u64| Msg::text(format!(r#"{{"t":"ack","n":{n}}}"#));
        type Frame<'a> = &'a dyn Fn(u64) -> Msg;
        let frames: [(&str, Frame, u64); 5] = [
            // Последнее подтверждение — на 40-й секунде.
            ("новые", &|i| ack(FROM + 100 * i), 50),
            ("одно и то же", &|_| ack(FROM + 100), 18),
            ("не отправленное", &|i| ack(FROM + 1000 + i), 10),
            ("размер", &|_| Msg::text(r#"{"t":"resize","cols":80,"rows":24}"#), 10),
            ("ввод", &|_| Msg::binary("x"), 10),
        ];
        for (what, frame, want) in frames {
            for answers in [false, true] {
                let mut p = Pair::new();
                let s = Srv::new(&p.hub);
                let mut first = s.open(A).await;
                let mut far = p.far();
                far.write_all(&bytes(FROM as usize)).await.unwrap();
                while first.got.len() < FROM as usize {
                    first.next().await.unwrap();
                }
                let sid = first.sid();
                let mut a = s.open(&format!("{A}&sid={sid}&have={FROM}")).await;
                assert_eq!(a.hello()["from"], FROM);
                far.write_all(&bytes(1000)).await.unwrap();
                while a.got.len() < 1000 {
                    a.next().await.unwrap();
                }
                let t = Instant::now();
                a.text("{").await;
                let gone = async {
                    s.conns.drained(HOUR).await;
                    t.elapsed().as_secs()
                };
                let window = async {
                    for i in 1..=5 {
                        sleep(8 * SEC).await;
                        // Соединения может уже не быть.
                        let _ = a.ws.send(frame(i)).await;
                    }
                    // Close ждал в канале: окно, дочитав хвост, отвечает.
                    if answers {
                        assert_eq!(a.code().await, BAD_MESSAGE);
                    }
                };
                let (took, ()) = tokio::join!(gone, window);
                assert_eq!(took, if answers { want.min(40) } else { want }, "{what}, {answers}");
            }
        }
    }

    // Читать соединение после ошибки нечего, а Close ещё не ушёл: окно не дочитало вывод. Мутация: конец
    // чтения — конец ожидания → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_close_written_after_read_failed() {
        let mut p = Pair::new();
        let mut a = Win::new(Srv::new(&p.hub).dial(1024), A).await;
        let mut far = p.far();
        far.write_all(&bytes(4000)).await.unwrap();
        sleep(SEC).await;
        a.ws.get_mut().write_all(&too_big()).await.unwrap();
        sleep(SEC).await;
        assert_eq!(a.code().await, TOO_BIG);
        assert_eq!(a.got, bytes(4000));
    }

    // Ответа на Close ещё нет, а сеанс уже свободен. Мутация: `Link` держится до ответного Close → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_closing_link_frees_session() {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let mut a = s.open(A).await;
        let _far = p.far();
        a.text("{").await;
        sleep(SEC).await;
        assert!(!busy(&s).await);
        assert_eq!(a.code().await, BAD_MESSAGE);
    }

    // Клиент закрыл сам: ответный Close пришёл, это обрыв, а не уход (B17). Мутации: Close клиента —
    // `close` сеанса; сокет бросается без ответа → красный.
    #[tokio::test(start_paused = true)]
    async fn ws_peer_close_keeps_session() {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let mut a = s.open(A).await;
        let _far = p.far();
        let t = Instant::now();
        a.ws.close(Some(Bye { code: 1001.into(), reason: "".into() })).await.unwrap();
        assert_eq!(a.code().await, 1001);
        s.conns.drained(HOUR).await;
        assert!(t.elapsed() < SEC);
        assert_eq!(s.open(B).await.sid(), a.sid());
        assert!(!dead(p.pids.only()));
    }

    // Программа вышла, а окно ещё читает хвост. Мутация: выход по ошибке `gone` → красный.
    #[tokio::test]
    async fn ws_exit_after_large_tail() {
        let d = TmpDir::new("ws-tail");
        let f = d.join("f");
        let mut said = from_child(&f);
        let (hub, pids, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        let mut a = Win::new(s.dial(1024), A).await;
        a.until("R\n").await;
        a.say(format!("head -c 204800 /dev/zero | tr '\\0' x; echo D >{}; exit 7\n", f.display())).await;
        assert_eq!(line(&mut said).await, "D");
        // Владелец ответит, когда программа подобрана и `gone` снят.
        while !dead(pids.only()) {
            hub.close("", "").await;
        }
        assert_eq!(a.code().await, DONE);
        assert_eq!(a.texts[1..], [json!({"t": "exit", "code": 7})]);
        assert!(a.got == format!("R\n{}", "x".repeat(204_800)).as_bytes());
    }

    // Мутации: требовать `application/json`; `client` не сверять; текст отказа — от разбора → красный.
    #[tokio::test]
    async fn close_endpoint_b17() {
        let (hub, pids, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        let sid = s.open(A).await.sid();
        let _b = s.open(&format!("{B}&takeover=1")).await;
        assert_eq!(s.close(&"0".repeat(32), "client-B", "x: y").await.0, 204);
        // Окно, у которого сеанс забрали.
        assert_eq!(s.close(&sid, "client-A", "x: y").await.0, 204);
        for body in ["SECRET", "", r#"{"sid":["SECRET"],"client":"client-B"}"#, r#"{"sid":"SECRET"}"#] {
            let (status, text) = s.http(&format!("POST {CLOSE_PATH} HTTP/1.1\r\n{}x: y", ours()), body).await;
            assert_eq!((status, serde_json::from_str::<Value>(&text).unwrap()["code"].as_str()), (400, Some("invalid_body")), "{body}");
            assert!(!text.contains("SECRET"), "{text}");
        }
        assert_eq!(s.http(&format!("GET {CLOSE_PATH} HTTP/1.1\r\n{}x: y", ours()), "").await.0, 405);
        assert!(!dead(pids.only()));
        assert_eq!(s.close(&sid, "client-B", "content-type: text/plain;charset=UTF-8").await, (204, String::new()));
        assert!(dead(pids.only()));
    }

    // B31. Мутации: сверка только у `ws`; отсутствие заголовка — годно → красный.
    #[tokio::test]
    async fn routes_check_core_version() {
        let (hub, pids, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        for version in ["x: y\r\n".to_owned(), format!("{HEADER_CORE_VERSION}: 0.0.0\r\n")] {
            for head in [format!("GET {WS_PATH}?{A} HTTP/1.1\r\n{version}{UPGRADE}"), format!("POST {CLOSE_PATH} HTTP/1.1\r\n{version}x: y"), format!("GET /x HTTP/1.1\r\n{version}x: y")] {
                let (status, body) = s.http(&head, "").await;
                assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()["code"].as_str()), (409, Some("version_mismatch")), "{head}");
            }
        }
        assert_eq!(pids.all(), [0i32; 0]);
    }

    // Мутации: границы длины; знаки не сверяются; ответ — после рукопожатия → красный.
    #[tokio::test]
    async fn ws_bad_client_param_400() {
        let (hub, pids, _k) = sh(EVAL);
        let s = Srv::new(&hub);
        let (long, eight) = ("a".repeat(65), "client=abc%2Ddef");
        for query in ["", "client", "client=", "client=1234567", "sid=client-A", eight, "client=client.A", &format!("client={long}")] {
            let (status, body) = s.http(&format!("GET {WS_PATH}?{query} HTTP/1.1\r\n{}{UPGRADE}", ours()), "").await;
            assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()["code"].as_str()), (400, Some("invalid_body")), "{query}");
        }
        // Без рукопожатия — отказ в той же форме.
        let (status, body) = s.http(&format!("GET {WS_PATH}?{A} HTTP/1.1\r\n{}x: y", ours()), "").await;
        assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()["code"].as_str()), (400, Some("invalid_body")));
        assert_eq!(pids.all(), [0i32; 0]);
        for client in ["aZ09_-bb", &long[1..]] {
            s.open(&format!("client={client}&takeover=1")).await;
        }
    }
}
