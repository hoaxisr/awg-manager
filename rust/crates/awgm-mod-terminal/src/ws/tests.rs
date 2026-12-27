//! Обвязка тестов соединения: модуль за каналом в памяти и окно.

use super::*;

use awgm_devkit::{TmpDir, within};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex};
use tokio::time::{advance, sleep};
use tokio_tungstenite::tungstenite::Message as Msg;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::CloseFrame as Bye;
use tokio_tungstenite::{WebSocketStream, client_async};

use crate::pty::tests::{from_child, line, to_child};
use crate::session::tests::{EVAL, Pair, SEC, bytes, dead, sh};
use crate::session::{Cfg, INPUT_MAX};

mod close;
mod frames;
mod link;
mod requests;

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

/// Начало двоичного кадра с маской и длиной 1 МиБ + 1; тела нет.
fn too_big() -> Vec<u8> {
    let mut head = vec![0x82, 0xff];
    head.extend((FRAME_MAX as u64 + 1).to_be_bytes());
    head.extend([0; 4]);
    head
}
