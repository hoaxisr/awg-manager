//! `FakeCore` — сервер `core.sock` для тестов модуля (feature `testkit`): пишет принятые
//! запросы, отвечает правилами теста, держит потоки `GET /events`.

use std::convert::Infallible;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};

use http_body_util::BodyExt;
use hyper::body::{Bytes, Frame, Incoming};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::HEADER_MODULE;
use crate::error::{Code, ErrorBody};
use crate::card::{BODY_MAX, ROWS_MAX, TEXT_MAX};
use crate::events::CoreEvent;

/// Ответ `GET …/card`: форма и пределы `awgm_proto::card`, ни одной из строк `secrets`.
pub fn assert_card(card: &Value, secrets: &[&str]) {
    let whole = card.to_string();
    assert!(whole.len() <= BODY_MAX, "карточка {} байт", whole.len());
    let rows = card["rows"].as_array().unwrap_or_else(|| panic!("нет rows: {card}"));
    assert!(rows.len() <= ROWS_MAX, "{} строк: {card}", rows.len());
    for text in rows.iter().flat_map(|r| [&r["label"], &r["value"]]) {
        let languages = text.as_str().map_or_else(|| vec![text["ru"].as_str(), text["en"].as_str()], |s| vec![Some(s)]);
        for s in languages {
            let s = s.unwrap_or_else(|| panic!("не текст: {text}"));
            assert!(s.chars().count() <= TEXT_MAX, "длинный текст: {s}");
        }
    }
    for secret in secrets {
        assert!(!secret.is_empty() && !whole.contains(secret), "в карточке {secret:?}: {card}");
    }
}

/// Запрос к API модуля через его сокет, как шлёт прокси ядра; тело ответа — JSON или `Null`.
#[cfg(feature = "start")]
pub async fn ask(app: axum::Router, method: &str, path: &str, body: &str) -> (u16, Value) {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let sock = std::env::temp_dir().join(format!("awgm-ask-{}-{n}.sock", std::process::id()));
    let server = crate::start::serve(crate::start::bind(&sock).expect("свободный сокет"), app);
    let stream = tokio::net::UnixStream::connect(&sock).await.expect("слушает");
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.expect("рукопожатие");
    tokio::spawn(conn);
    let req = Request::builder().method(method).uri(path).header("host", "localhost").header(crate::HEADER_CORE_VERSION, crate::VERSION);
    let resp = tx.send_request(req.body(http_body_util::Full::new(Bytes::from(body.to_owned()))).expect("запрос")).await.expect("ответ");
    let status = resp.status().as_u16();
    let b = resp.into_body().collect().await.expect("тело").to_bytes();
    drop(server.close());
    let _ = std::fs::remove_file(sock);
    (status, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).expect("JSON") })
}

/// Принятый запрос.
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub module: Option<String>,
    /// Тело JSON; пустое — `Null`, не JSON — строка как есть.
    pub body: Value,
}

type Hook = Arc<dyn Fn(&Recorded) + Send + Sync>;

#[derive(Default)]
struct State {
    requests: Vec<Recorded>,
    /// (метод, префикс пути, статус, тело); совпадение ищется с конца.
    rules: Vec<(String, String, u16, Value)>,
    hooks: Vec<(String, String, Hook)>,
    streams: Vec<mpsc::UnboundedSender<Bytes>>,
    refuse_events: bool,
}

#[derive(Clone)]
pub struct FakeCore(Arc<Mutex<State>>);

impl FakeCore {
    /// Слушает `sock` (прежний файл снимается) до конца рантайма теста.
    pub async fn start(sock: &Path) -> FakeCore {
        let _ = std::fs::remove_file(sock);
        let l = tokio::net::UnixListener::bind(sock).unwrap_or_else(|e| panic!("bind {}: {e}", sock.display()));
        let fake = FakeCore(Arc::default());
        let f = fake.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = l.accept().await {
                let f = f.clone();
                let svc = hyper::service::service_fn(move |req| {
                    let f = f.clone();
                    async move { f.serve(req).await }
                });
                tokio::spawn(hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), svc));
            }
        });
        fake
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.lock().requests.clone()
    }

    /// Ответ на запросы с `method` и путём, начинающимся с `path_prefix`. Правило с теми же
    /// (метод, префикс) заменяет прежнее (F13); из совпавших действует добавленное последним.
    pub fn rule(&self, method: &str, path_prefix: &str, status: u16, body: Value) {
        let mut s = self.lock();
        s.rules.retain(|(m, p, ..)| !(m == method && p == path_prefix));
        s.rules.push((method.to_owned(), path_prefix.to_owned(), status, body));
    }

    /// `f` зовётся при приёме запроса, до выбора ответа: правило, поставленное из `f`,
    /// действует уже на этот запрос.
    pub fn on(&self, method: &str, path_prefix: &str, f: impl Fn(&Recorded) + Send + Sync + 'static) {
        self.lock().hooks.push((method.to_owned(), path_prefix.to_owned(), Arc::new(f)));
    }

    /// Событие всем открытым `GET /events`.
    pub fn emit(&self, e: CoreEvent) {
        self.send_raw(frame(&e));
    }

    /// Произвольный кадр SSE — для проверки разбора клиентом.
    #[cfg(test)]
    pub(crate) fn emit_raw(&self, s: &str) {
        self.send_raw(Bytes::copy_from_slice(s.as_bytes()));
    }

    /// Оборвать открытые потоки.
    pub fn drop_events(&self) {
        self.lock().streams.clear();
    }

    /// Новые `GET /events` — обрыв соединения без ответа (запрос записывается).
    pub fn refuse_events(&self, on: bool) {
        self.lock().refuse_events = on;
    }

    fn send_raw(&self, b: Bytes) {
        self.lock().streams.retain(|tx| tx.send(b.clone()).is_ok());
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Паника теста под замком не должна прятать его сообщение за PoisonError.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn serve(&self, req: Request<Incoming>) -> Result<Response<Chan>, String> {
        let method = req.method().as_str().to_owned();
        let path = req.uri().path().to_owned();
        let module = req.headers().get(HEADER_MODULE).and_then(|v| v.to_str().ok()).map(str::to_owned);
        let raw = req.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
        let body = if raw.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&raw).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into_owned()))
        };
        let rec = Recorded { method, path, module, body };
        let hooks: Vec<Hook> = {
            let mut s = self.lock();
            s.requests.push(rec.clone());
            s.hooks.iter().filter(|(m, p, _)| *m == rec.method && rec.path.starts_with(p)).map(|(.., f)| f.clone()).collect()
        };
        // Без замка: хук может звать методы фейка.
        for f in hooks {
            f(&rec);
        }
        let is_events = rec.method == "GET" && rec.path == "/events";
        let mut s = self.lock();
        if is_events && s.refuse_events {
            return Err("refuse_events".into());
        }
        let rule = s.rules.iter().rev().find(|(m, p, ..)| *m == rec.method && rec.path.starts_with(p.as_str()));
        if let Some((.., status, body)) = rule {
            return Ok(reply(*status, Some(body)));
        }
        Ok(match (rec.method.as_str(), rec.path.as_str()) {
            ("POST", "/ready" | "/blocked" | "/events") => reply(204, None),
            ("GET", "/events") => {
                let (tx, rx) = mpsc::unbounded_channel();
                // Как ядро: `connected`, затем текущее `viewers` (зрителей у фейка нет).
                for e in [CoreEvent::Connected { core_version: crate::VERSION.into(), instance_id: "fake".into() }, CoreEvent::Viewers { present: false }] {
                    tx.send(frame(&e)).expect("приёмник жив");
                }
                s.streams.push(tx);
                Response::builder().header("content-type", "text/event-stream").body(Chan(rx)).expect("ответ собирается")
            }
            ("GET", "/tunnels") => reply(200, Some(&json!([]))),
            _ => reply(404, Some(&json!(ErrorBody::new(Code::NotFound, rec.path)))),
        })
    }
}

fn frame(e: &CoreEvent) -> Bytes {
    Bytes::from(format!("event: {}\ndata: {}\n\n", e.name(), e.data()))
}

fn reply(status: u16, body: Option<&Value>) -> Response<Chan> {
    let (tx, rx) = mpsc::unbounded_channel();
    if let Some(b) = body {
        tx.send(Bytes::from(b.to_string())).expect("приёмник жив");
    }
    Response::builder().status(status).header("content-type", "application/json").body(Chan(rx)).expect("ответ собирается")
}

/// Тело ответа из канала: конец канала — конец тела. Одно тело на все ответы фейка.
struct Chan(mpsc::UnboundedReceiver<Bytes>);

impl hyper::body::Body for Chan {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0.poll_recv(cx).map(|b| b.map(|b| Ok(Frame::data(b))))
    }
}
