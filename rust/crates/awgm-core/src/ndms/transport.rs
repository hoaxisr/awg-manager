//! Транспорт RCI: HTTP/1.1 к ndm по одному соединению (Р2). Запросы идут строго
//! по одному через очередь задачи-владельца — как их и так обрабатывает сам ndm.
//! Повтор только по причине (Р5): запрос не ушёл в соединение или ушёл GET; и ещё
//! один — после отказа по токену (B3).

use super::scgi;
use super::token::{self, TOKEN_HEADER, Token};
use super::{Firmware, Ndmc};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1::{self, SendRequest};
use hyper::{Method, Request, StatusCode, Uri, header};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Отказ прошивки 5.01.C.9: loopback :79 закрыт, RCI доступен только через SCGI-сокет.
const LOOPBACK_CLOSED: &str = "0x1867";

/// Один срок на всю работу с запросом — от момента, когда владелец взял его из очереди:
/// connect, ожидание готовности соединения, отправка, повторная отправка (Р5) и чтение
/// тела целиком (`show running-config` ~0,9 с). Выпуск токена ndmc в срок не входит (B3,
/// см. `spawn`). Отсчёт идёт не позже отправки, поэтому
/// срок истекает только раньше, чем «от отправки», и никогда позже — консервативно.
pub const RCI_TIMEOUT: Duration = Duration::from_secs(30);
/// От постановки в очередь до отправки: больше `RCI_TIMEOUT`, чтобы пережить
/// один зависший запрос впереди.
pub const RCI_QUEUE_TIMEOUT: Duration = Duration::from_secs(45);

pub struct RciConfig {
    pub addr: SocketAddr,
    pub timeout: Duration,
    pub queue_timeout: Duration,
    pub scgi_socket: PathBuf,
    pub ndmc: Option<Arc<dyn Ndmc>>,
    pub firmware: Option<Firmware>,
    /// Описание (`user-data`) своих токенов: выпуск снимает только токены с ним.
    pub token_description: &'static str,
}

impl RciConfig {
    pub fn router() -> Self {
        Self {
            addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 79)),
            timeout: RCI_TIMEOUT,
            queue_timeout: RCI_QUEUE_TIMEOUT,
            scgi_socket: PathBuf::from("/var/run/ndm.scgi.socket"),
            ndmc: None,
            firmware: None,
            token_description: token::TOKEN_DESCRIPTION,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Queue,
    Reply,
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Stage::Queue => "истёк срок очереди",
            Stage::Reply => "истёк срок ответа",
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RciError {
    #[error("rci {addr}: {source}")]
    Connect { addr: String, source: io::Error },
    /// Запрос отправлен, соединение оборвалось до ответа: команда могла примениться.
    #[error("{op}: соединение оборвалось до ответа")]
    Lost { op: String },
    #[error("{op}: {stage}")]
    Timeout { op: String, stage: Stage },
    /// `detail` — заголовок `X-Detail` (код ошибки ndm, например `0x2312`).
    #[error("{op}: HTTP {status}{}", detail.as_ref().map(|d| format!(" ({d})")).unwrap_or_default())]
    Http { op: String, status: u16, detail: Option<String> },
    #[error("{op}: {msg}")]
    Body { op: String, msg: String },
    /// Путь не разбирается в URI (CLI `ndms get` берёт его у человека): запрос не отправлен.
    #[error("{op}: негодный путь: {msg}")]
    BadPath { op: String, msg: String },
    #[error("rci: транспорт остановлен")]
    Closed,
}

/// Запрос в очереди владельца.
struct Req {
    call: Call,
    /// Владелец взял запрос в работу; закрыт вызывающим — запрос не отправляется.
    start: oneshot::Sender<()>,
    reply: oneshot::Sender<Result<Value, RciError>>,
}

struct Call {
    method: Method,
    uri: Uri,
    body: Bytes,
    op: String,
}

impl Call {
    fn build(&self, addr: SocketAddr, ua: &str, token: Option<&str>) -> Request<Full<Bytes>> {
        let mut b = Request::builder()
            .method(self.method.clone())
            .uri(self.uri.clone())
            .header(header::HOST, addr.to_string())
            .header(header::USER_AGENT, ua);
        if self.method == Method::POST {
            b = b.header(header::CONTENT_TYPE, "application/json");
        }
        if let Some(t) = token {
            b = b.header(TOKEN_HEADER, t);
        }
        // Метод, Uri и значения заголовков уже валидны по типу или постоянны (User-Agent — из
        // VERSION, его проверяет тест транспорта), токен — только
        // [A-Za-z0-9] (token::parse_generated): сборка не отказывает.
        b.body(Full::new(self.body.clone())).expect("valid request parts")
    }
}

/// `User-Agent` всех запросов ядра к роутеру — RCI и `/auth`: по нему наш запрос узнаётся в `show
/// authentication session`.
pub fn user_agent() -> String {
    format!("awgm-core/{}", crate::VERSION)
}

#[derive(Clone)]
pub struct Rci {
    jobs: mpsc::UnboundedSender<Req>,
    queue_timeout: Duration,
}

/// Запускает задачу-владельца соединения (нужен tokio-рантайм). Соединение
/// открывается лениво, при первом запросе.
pub fn spawn(cfg: RciConfig) -> Rci {
    let (jobs, mut rx) = mpsc::unbounded_channel::<Req>();
    let queue_timeout = cfg.queue_timeout;
    let ua = user_agent();
    tokio::spawn(async move {
        let mut conn: Option<Conn> = None;
        let mut use_scgi = false;
        let mut token = Token::new(cfg.ndmc.clone(), cfg.firmware, cfg.token_description);
        while let Some(Req { call, start, reply }) = rx.recv().await {
            // Вызывающий уже отказался по сроку очереди — запрос не отправляем вовсе.
            if start.send(()).is_err() {
                continue;
            }
            let mut deadline;
            let mut r;
            if use_scgi {
                deadline = Instant::now() + cfg.timeout;
                // По SCGI токен не шлётся (`AUTH_ALLOWED=1`), выпускать его незачем.
                r = scgi_by(deadline, &cfg.scgi_socket, &ua, &call).await;
            } else {
                // Выпуск токена — вне срока запроса: срок запроса не обрывает выпуск посередине,
                // между `generate` и снятием прежних токенов (у каждого вызова ndmc свой
                // NDMC_TIMEOUT; токен, выпущенный убитым по нему ndmc, снимет следующий удачный
                // выпуск). Цена: в худшем случае выпуск плюс запрос дольше RCI_QUEUE_TIMEOUT, и
                // следующий в очереди получает Stage::Queue — принято.
                let sent = token.current().await.map(str::to_owned);
                deadline = Instant::now() + cfg.timeout;
                r = exchange_by(deadline, cfg.addr, &mut conn, &ua, &call, sent.as_deref()).await;
                if r.as_ref().is_err_and(token::rejects_token) {
                    let t = Instant::now();
                    let fresh = token.rejected().await.map(str::to_owned);
                    // Перевыпуск в срок не входит — по той же причине, что и первый выпуск.
                    deadline += t.elapsed();
                    // Отказ по токену отбит до исполнения команды — ответ получен, поэтому повтор
                    // допустим и для POST (это не Р5). Токена не было и не появилось — повторять незачем.
                    if sent.is_some() || fresh.is_some() {
                        r = exchange_by(deadline, cfg.addr, &mut conn, &ua, &call, fresh.as_deref()).await;
                    }
                }
                // Тот же довод: 403 0x1867 отбит до исполнения, повтор по SCGI допустим для POST.
                // Переключение — до конца жизни процесса: прошивка меняется только с ребутом,
                // а он перезапускает демон. Срок общий с первой попыткой.
                if r.as_ref().is_err_and(is_loopback_closed) {
                    use_scgi = true;
                    conn = None;
                    r = scgi_by(deadline, &cfg.scgi_socket, &ua, &call).await;
                }
            }
            let _ = reply.send(r);
        }
    });
    Rci { jobs, queue_timeout }
}

impl Rci {
    /// `GET /rci/<path>`.
    pub async fn get(&self, path: &str) -> Result<Value, RciError> {
        self.call(Method::GET, format!("/rci/{path}"), Bytes::new()).await
    }

    /// `POST /rci/` — без слеша ndm отвечает 405. Только внутри `ndms`: запись идёт через фасад.
    pub(in crate::ndms) async fn post(&self, body: &Value) -> Result<Value, RciError> {
        // Value сериализуется всегда: ключи — строки. to_vec не экранирует HTML.
        let body = serde_json::to_vec(body).expect("Value serializes");
        self.call(Method::POST, "/rci/".to_owned(), body.into()).await
    }

    async fn call(&self, method: Method, uri: String, body: Bytes) -> Result<Value, RciError> {
        let op = format!("{method} {uri}");
        let uri: Uri = match uri.parse() {
            Ok(u) => u,
            Err(e) => return Err(RciError::BadPath { op, msg: e.to_string() }),
        };
        let (start, mut started) = oneshot::channel();
        let (reply, answer) = oneshot::channel();
        let req = Req { call: Call { method, uri, body, op: op.clone() }, start, reply };
        self.jobs.send(req).map_err(|_| RciError::Closed)?;
        match tokio::time::timeout(self.queue_timeout, &mut started).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(RciError::Closed),
            Err(_) => {
                // close() до проверки: после него владелец запрос уже не возьмёт, а сигнал,
                // пришедший раньше, try_recv ещё отдаст — гонки «отказались, но отправлено» нет.
                started.close();
                if started.try_recv().is_err() {
                    return Err(RciError::Timeout { op, stage: Stage::Queue });
                }
            }
        }
        answer.await.map_err(|_| RciError::Closed)?
    }
}

fn is_loopback_closed(e: &RciError) -> bool {
    matches!(e, RciError::Http { status: 403, detail: Some(d), .. } if d.contains(LOOPBACK_CLOSED))
}

async fn scgi_by(deadline: Instant, path: &Path, ua: &str, req: &Call) -> Result<Value, RciError> {
    let op = || req.op.clone();
    let uri = req.uri.path_and_query().map_or("/", |p| p.as_str());
    let content_type = if req.method == Method::POST { "application/json" } else { "" };
    let fut = scgi::request(path, req.method.as_str(), uri, content_type, ua, &req.body);
    let reply = match tokio::time::timeout_at(deadline, fut).await {
        Err(_) => return Err(RciError::Timeout { op: op(), stage: Stage::Reply }),
        Ok(Ok(r)) => r,
        Ok(Err(scgi::Failure::Connect(e))) => return Err(RciError::Connect { addr: path.display().to_string(), source: e }),
        Ok(Err(scgi::Failure::Lost)) => return Err(RciError::Lost { op: op() }),
        Ok(Err(scgi::Failure::Bad(msg))) => return Err(RciError::Body { op: op(), msg }),
    };
    if !(200..300).contains(&reply.status) {
        return Err(RciError::Http { op: op(), status: reply.status, detail: reply.detail.as_deref().map(super::write::redact_keys) });
    }
    serde_json::from_slice(&reply.body).map_err(|e| RciError::Body { op: op(), msg: e.to_string() })
}

struct Conn {
    send: SendRequest<Full<Bytes>>,
    task: JoinHandle<()>,
}

impl Drop for Conn {
    /// Сокет закрывается сразу, а не когда hyper заметит брошенный `SendRequest`.
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn connect(addr: SocketAddr) -> Result<Conn, RciError> {
    let err = |source| RciError::Connect { addr: addr.to_string(), source };
    let tcp = TcpStream::connect(addr).await.map_err(err)?;
    let (send, conn) = http1::handshake(TokioIo::new(tcp)).await.map_err(|e| err(io::Error::other(e)))?;
    // Ошибка соединения доходит до запроса через SendRequest; здесь её некому отдать.
    let task = tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok(Conn { send, task })
}

/// Чем кончилась попытка, не давшая ответа.
enum Fail {
    /// Запрос не ушёл в соединение — повторять безопасно.
    Unsent,
    /// Запрос ушёл, соединение оборвалось до конца ответа.
    Dropped,
    Other(RciError),
}

async fn exchange_by(
    deadline: Instant,
    addr: SocketAddr,
    conn: &mut Option<Conn>,
    ua: &str,
    req: &Call,
    token: Option<&str>,
) -> Result<Value, RciError> {
    match tokio::time::timeout_at(deadline, exchange(addr, conn, ua, req, token)).await {
        Ok(r) => r,
        Err(_) => {
            // Опоздавший ответ не должен достаться следующему запросу: соединение закрываем.
            // hyper и сам закрывает его, когда брошен ожидающий ответ или недочитанное тело
            // (поэтому мутация «убрать строку» остаётся зелёной); строка делает закрытие
            // явным, немедленным и не зависящим от внутренностей hyper.
            *conn = None;
            Err(RciError::Timeout { op: req.op.clone(), stage: Stage::Reply })
        }
    }
}

async fn exchange(
    addr: SocketAddr,
    conn: &mut Option<Conn>,
    ua: &str,
    req: &Call,
    token: Option<&str>,
) -> Result<Value, RciError> {
    let (status, detail, body) = match attempt(addr, conn, req.build(addr, ua, token)).await {
        Ok(r) => r,
        Err(Fail::Other(e)) => return Err(e),
        // Р5: отправленный POST не повторяется никогда — команда могла примениться.
        Err(Fail::Dropped) if req.method == Method::POST => return Err(RciError::Lost { op: req.op.clone() }),
        // Неотправленный запрос или оборванный GET — одна повторная отправка на новом соединении, сразу.
        Err(Fail::Unsent | Fail::Dropped) => {
            *conn = None;
            match attempt(addr, conn, req.build(addr, ua, token)).await {
                Ok(r) => r,
                Err(Fail::Other(e)) => return Err(e),
                Err(Fail::Dropped) => return Err(RciError::Lost { op: req.op.clone() }),
                Err(Fail::Unsent) => {
                    let source = io::Error::new(io::ErrorKind::NotConnected, "соединение закрылось до отправки");
                    return Err(RciError::Connect { addr: addr.to_string(), source });
                }
            }
        }
    };
    if !status.is_success() {
        // Текст ndm идёт в причину и журнал — ключи вырезаются (ре-ревью, как в `write`).
        return Err(RciError::Http { op: req.op.clone(), status: status.as_u16(), detail: detail.as_deref().map(super::write::redact_keys) });
    }
    serde_json::from_slice(&body).map_err(|e| RciError::Body { op: req.op.clone(), msg: e.to_string() })
}

async fn attempt(
    addr: SocketAddr,
    conn: &mut Option<Conn>,
    req: Request<Full<Bytes>>,
) -> Result<(StatusCode, Option<String>, Bytes), Fail> {
    // Р5: закрытое соединение открывается заново до отправки.
    if conn.as_ref().is_none_or(|c| c.send.is_closed()) {
        *conn = Some(connect(addr).await.map_err(Fail::Other)?);
    }
    // Инвариант: строкой выше соединение открыто или функция уже вернулась.
    let c = conn.as_mut().expect("connection opened above");
    if c.send.ready().await.is_err() {
        return Err(Fail::Unsent);
    }
    let res = match c.send.try_send_request(req).await {
        Ok(res) => res,
        // hyper возвращает запрос, только если тот не был записан в соединение.
        Err(mut e) => return Err(if e.take_message().is_some() { Fail::Unsent } else { Fail::Dropped }),
    };
    let status = res.status();
    let detail = res.headers().get("x-detail").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let body = res.into_body().collect().await.map_err(|_| Fail::Dropped)?.to_bytes();
    Ok((status, detail, body))
}

#[cfg(test)]
pub(in crate::ndms) mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::Instant;

    fn cfg(addr: SocketAddr) -> RciConfig {
        RciConfig { addr, ..RciConfig::router() }
    }

    pub(in crate::ndms) use crate::testutil::{read_req, resp};

    /// Сервер с keep-alive: на каждый запрос — ответ `f(голова)`; головы копятся по порядку.
    async fn serve(f: fn(&str) -> String) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let h = heads.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let h = h.clone();
                tokio::spawn(async move {
                    while let Some((head, _)) = read_req(&mut s).await {
                        h.lock().unwrap().push(head.clone());
                        s.write_all(f(&head).as_bytes()).await.unwrap();
                    }
                });
            }
        });
        (addr, heads)
    }

    #[tokio::test]
    async fn rci_get_returns_json() {
        let (addr, _) = serve(|head| {
            if head.starts_with("get /rci/show/version/ http/1.1") {
                resp("200 OK", "", r#"{"release":"5.02.C.2.0-1"}"#)
            } else {
                resp("404 Not Found", "", "")
            }
        })
        .await;
        let v = spawn(cfg(addr)).get("show/version/").await.unwrap();
        assert_eq!(v, json!({"release": "5.02.C.2.0-1"}));
    }

    #[tokio::test]
    async fn rci_post_hits_trailing_slash() {
        let (addr, _) = serve(|head| {
            if head.starts_with("post /rci/ http/1.1") {
                resp("200 OK", "", "{}")
            } else {
                resp("405 Method Not Allowed", "", "")
            }
        })
        .await;
        let v = spawn(cfg(addr)).post(&json!({"system": {}})).await.unwrap();
        assert_eq!(v, json!({}));
    }

    #[tokio::test]
    async fn rci_sends_host_user_agent_content_type() {
        let (addr, heads) = serve(|_| resp("200 OK", "", "{}")).await;
        let rci = spawn(cfg(addr));
        rci.get("show/version/").await.unwrap();
        rci.post(&json!({})).await.unwrap();
        let heads = heads.lock().unwrap().clone();
        let ua = format!("\r\nuser-agent: awgm-core/{}\r\n", crate::VERSION.to_lowercase());
        let host = format!("\r\nhost: {addr}\r\n");
        let ct = "\r\ncontent-type: application/json\r\n";
        assert!(heads[0].contains(&ua) && heads[0].contains(&host), "{}", heads[0]);
        assert!(!heads[0].contains(ct), "{}", heads[0]);
        assert!(heads[1].contains(&ua) && heads[1].contains(&host) && heads[1].contains(ct), "{}", heads[1]);
    }

    #[tokio::test]
    async fn rci_http_error_carries_x_detail() {
        let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x9999\r\n", "")).await;
        let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
        assert!(
            matches!(&e, RciError::Http { status: 403, detail: Some(d), .. } if d == "0x9999"),
            "{e:?}"
        );
    }

    #[tokio::test]
    async fn rci_body_not_json_is_error() {
        let (addr, _) = serve(|_| resp("200 OK", "", "oops")).await;
        let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
        assert!(matches!(e, RciError::Body { .. }), "{e:?}");
    }

    #[tokio::test]
    async fn rci_reconnects_after_connection_drop() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let a = accepts.clone();
        // Слушатель живёт весь тест; каждое соединение — один ответ и закрытие.
        // Тест держит свойство «сервер закрыл соединение после ответа — следующий GET
        // проходит по новому соединению, без ошибки». Саму проверку `is_closed()` перед
        // отправкой он не держит и держать не может: без неё закрытое соединение даёт отказ
        // `ready()`/неотправленный запрос и тот же переход на новое соединение — снаружи
        // неотличимо. Гонка: FIN или RST придёт после записи второго GET — тогда это «обрыв после
        // отправки GET», одна повторная отправка на новом соединении; сервер второй запрос
        // на первом соединении не читает, поэтому accept всё равно ровно 2.
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                a.fetch_add(1, SeqCst);
                if read_req(&mut s).await.is_some() {
                    s.write_all(resp("200 OK", "", "{}").as_bytes()).await.unwrap();
                }
                // shutdown, а не drop: EOF сразу (implementer-common).
                let _ = s.shutdown().await;
            }
        });
        let rci = spawn(cfg(addr));
        rci.get("show/version/").await.unwrap();
        rci.get("show/version/").await.unwrap();
        assert_eq!(accepts.load(SeqCst), 2);
    }

    /// Сервер дочитывает каждый запрос и рвёт соединение без ответа; `answer_from` —
    /// с какого по счёту запроса (с 1) отвечать. Возвращает счётчик запросов.
    async fn drop_server(answer_from: usize) -> (SocketAddr, Arc<AtomicUsize>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let n = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                while read_req(&mut s).await.is_some() {
                    if n.fetch_add(1, SeqCst) + 1 < answer_from {
                        break;
                    }
                    s.write_all(resp("200 OK", "", r#"{"ok":1}"#).as_bytes()).await.unwrap();
                }
                // shutdown, а не drop: EOF сразу (implementer-common).
                let _ = s.shutdown().await;
            }
        });
        (addr, seen)
    }

    #[tokio::test]
    async fn rci_post_not_resent_after_dispatch() {
        let (addr, seen) = drop_server(usize::MAX).await;
        let e = spawn(cfg(addr)).post(&json!({"interface": {}})).await.unwrap_err();
        assert!(matches!(e, RciError::Lost { .. }), "{e:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.load(SeqCst), 1);
    }

    #[tokio::test]
    async fn rci_get_resent_once_after_dispatch_drop() {
        let (addr, seen) = drop_server(2).await;
        let v = spawn(cfg(addr)).get("show/version/").await.unwrap();
        assert_eq!(v, json!({"ok": 1}));
        assert_eq!(seen.load(SeqCst), 2);

        let (addr, seen) = drop_server(usize::MAX).await;
        let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
        assert!(matches!(e, RciError::Lost { .. }), "{e:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.load(SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_timeout_drops_connection() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let late = Arc::new(tokio::sync::Notify::new());
        let (a, lt) = (accepts.clone(), late.clone());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let n = a.fetch_add(1, SeqCst) + 1;
                let lt = lt.clone();
                tokio::spawn(async move {
                    if n == 1 {
                        // Первое соединение молчит, а после срока дописывает опоздавший ответ
                        // и дальше на всё отвечает им же.
                        read_req(&mut s).await;
                        lt.notified().await;
                        let _ = s.write_all(resp("200 OK", "", r#"{"late":true}"#).as_bytes()).await;
                        while read_req(&mut s).await.is_some() {
                            let _ = s.write_all(resp("200 OK", "", r#"{"late":true}"#).as_bytes()).await;
                        }
                    } else {
                        while read_req(&mut s).await.is_some() {
                            s.write_all(resp("200 OK", "", r#"{"n":2}"#).as_bytes()).await.unwrap();
                        }
                    }
                });
            }
        });
        let c = cfg(addr);
        let timeout = c.timeout;
        let rci = spawn(c);
        let t0 = Instant::now();
        let e = rci.get("show/version/").await.unwrap_err();
        assert!(matches!(e, RciError::Timeout { stage: Stage::Reply, .. }), "{e:?}");
        assert!(t0.elapsed() >= timeout && t0.elapsed() < timeout + Duration::from_secs(1), "{:?}", t0.elapsed());
        late.notify_one();
        tokio::task::yield_now().await;
        let v = rci.get("show/version/").await.unwrap();
        assert_eq!(v, json!({"n": 2}));
        assert_eq!(accepts.load(SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_queue_wait_bounded_and_unsent() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let n = seen.clone();
        // Ни на что не отвечает; соединения держит до конца теста.
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let n = n.clone();
                tokio::spawn(async move {
                    while read_req(&mut s).await.is_some() {
                        n.fetch_add(1, SeqCst);
                    }
                });
            }
        });
        let c = RciConfig { timeout: Duration::from_secs(30), queue_timeout: Duration::from_secs(5), ..cfg(addr) };
        let (timeout, queue_timeout) = (c.timeout, c.queue_timeout);
        let rci = spawn(c);
        let first = tokio::spawn({
            let rci = rci.clone();
            async move { rci.get("show/running-config/").await }
        });
        while seen.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let t0 = Instant::now();
        let e = rci.get("show/version/").await.unwrap_err();
        assert!(matches!(e, RciError::Timeout { stage: Stage::Queue, .. }), "{e:?}");
        assert!(t0.elapsed() >= queue_timeout && t0.elapsed() < timeout, "{:?}", t0.elapsed());
        let e = first.await.unwrap().unwrap_err();
        assert!(matches!(e, RciError::Timeout { stage: Stage::Reply, .. }), "{e:?}");
        tokio::time::sleep(timeout).await;
        assert_eq!(seen.load(SeqCst), 1);
    }

    // Вызывающий брошен, пока запрос ждал в очереди (снятая задача туннеля при остановке):
    // владелец его не шлёт. Мутация: без проверки `start` → второй запрос уходит, красный.
    #[tokio::test(start_paused = true)]
    async fn rci_dropped_queued_request_not_sent() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let seen = Arc::new(AtomicUsize::new(0));
        let n = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let n = n.clone();
                tokio::spawn(async move {
                    while read_req(&mut s).await.is_some() {
                        n.fetch_add(1, SeqCst);
                    }
                });
            }
        });
        let c = RciConfig { timeout: Duration::from_secs(30), queue_timeout: Duration::from_secs(45), ..cfg(addr) };
        let rci = spawn(c);
        let first = tokio::spawn({
            let rci = rci.clone();
            async move { rci.get("show/running-config/").await }
        });
        while seen.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let queued = tokio::spawn({
            let rci = rci.clone();
            async move { rci.get("show/version/").await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        queued.abort();
        assert!(first.await.unwrap().is_err());
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(seen.load(SeqCst), 1);
    }

    /// Фейк SCGI-сокета в tempdir: на каждое соединение читает netstring + тело, копит
    /// (заголовки как есть, тело) и отвечает `reply`.
    /// Сокет лежит во временном каталоге: держать `TmpDir` до конца теста.
    async fn scgi_fake(reply: &'static str) -> (TmpDir, PathBuf, Arc<Mutex<Vec<(String, Vec<u8>)>>>) {
        let d = TmpDir::new("scgi");
        let path = d.join("scgi.sock");
        let l = tokio::net::UnixListener::bind(&path).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // Читаем, пока не набрались netstring и CONTENT_LENGTH тела.
                let (hdrs, body) = loop {
                    let n = s.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let Some(c) = buf.iter().position(|&b| b == b':') else { continue };
                    let hl: usize = std::str::from_utf8(&buf[..c]).unwrap().parse().unwrap();
                    if buf.len() < c + 1 + hl + 1 {
                        continue;
                    }
                    let hdrs = String::from_utf8(buf[c + 1..c + 1 + hl].to_vec()).unwrap();
                    let cl: usize = hdrs.strip_prefix("CONTENT_LENGTH\0").unwrap().split('\0').next().unwrap().parse().unwrap();
                    let body = buf[c + 2 + hl..].to_vec();
                    if body.len() >= cl {
                        break (hdrs, body);
                    }
                };
                s2.lock().unwrap().push((hdrs, body));
                s.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (d, path, seen)
    }

    const SCGI_OK: &str = "Status: 200 OK\r\nContent-Type: application/json\r\n\r\n{\"via\":\"scgi\"}";

    #[tokio::test]
    async fn rci_scgi_switch_on_0x1867_replays_body() {
        let (addr, heads) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867, invalid query string\r\n", "")).await;
        let (_d, path, seen) = scgi_fake(SCGI_OK).await;
        let rci = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) });
        let body = json!({"interface": {"Wireguard0": {"up": true}}});
        assert_eq!(rci.post(&body).await.unwrap(), json!({"via": "scgi"}));
        // Следующий запрос идёт сразу в SCGI: HTTP-фейк его не видит.
        assert_eq!(rci.get("show/version/").await.unwrap(), json!({"via": "scgi"}));
        assert_eq!(heads.lock().unwrap().len(), 1);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].1, serde_json::to_vec(&body).unwrap());
        assert!(seen[0].0.contains("REQUEST_METHOD\0POST\0REQUEST_URI\0/rci/\0"), "{:?}", seen[0].0);
        assert!(seen[1].0.contains("REQUEST_METHOD\0GET\0REQUEST_URI\0/rci/show/version/\0"), "{:?}", seen[1].0);
        assert!(seen[1].1.is_empty());
    }

    #[tokio::test]
    async fn rci_scgi_other_403_stays_on_http() {
        let (addr, heads) = serve(|_| resp("403 Forbidden", "x-detail: 0x9999\r\n", "")).await;
        let (_d, path, seen) = scgi_fake(SCGI_OK).await;
        let rci = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) });
        for _ in 0..2 {
            let e = rci.get("show/version/").await.unwrap_err();
            assert!(matches!(&e, RciError::Http { status: 403, .. }), "{e:?}");
        }
        assert_eq!(heads.lock().unwrap().len(), 2);
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rci_scgi_http_error_carries_detail() {
        let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867\r\n", "")).await;
        let (_d, path, _) = scgi_fake("Status: 500 Oops\r\nX-Detail: 0x7777\r\n\r\n").await;
        let e = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) }).get("a/").await.unwrap_err();
        assert!(matches!(&e, RciError::Http { status: 500, detail: Some(d), .. } if d == "0x7777"), "{e:?}");
    }

    // Ре-ревью: `X-Detail` с ключом — ключ вырезан на обоих путях. Мутация: без
    // `redact_keys` на HTTP / на SCGI → красный.
    #[tokio::test]
    async fn rci_http_detail_key_redacted() {
        const K: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
        let (addr, _) = serve(|_| resp("403 Forbidden", &format!("x-detail: 0x1234, bad key {K}\r\n"), "")).await;
        let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
        assert!(matches!(&e, RciError::Http { detail: Some(d), .. } if d == "0x1234, bad key <ключ>"), "{e:?}");
        let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867\r\n", "")).await;
        let (_d, path, _) = scgi_fake(format!("Status: 500 Oops\r\nX-Detail: bad key {K}\r\n\r\n").leak()).await;
        let e = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) }).get("a/").await.unwrap_err();
        assert!(matches!(&e, RciError::Http { detail: Some(d), .. } if d == "bad key <ключ>"), "{e:?}");
    }

    #[tokio::test]
    async fn rci_scgi_missing_socket_is_error() {
        let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867\r\n", "")).await;
        let d = TmpDir::new("scgi");
        let path = d.join("absent.sock");
        let e = spawn(RciConfig { scgi_socket: path, ..cfg(addr) }).get("a/").await.unwrap_err();
        assert!(matches!(&e, RciError::Connect { addr, .. } if addr.ends_with("absent.sock")), "{e:?}");
    }

    #[tokio::test]
    async fn rci_connect_refused_is_connect_error() {
        // Порт держит сокет без listen: connect получает RST, а ядро не отдаст порт
        // фейку параллельного теста. Освобождённый порт (bind → drop) отдать могло — запрос
        // тогда уходил в чужой фейк.
        let sock = tokio::net::TcpSocket::new_v4().unwrap();
        sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = sock.local_addr().unwrap();
        let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
        assert!(matches!(e, RciError::Connect { .. }), "{e:?}");
        assert!(e.to_string().contains(&addr.to_string()), "{e}");
    }

    /// Go TestNoDirectRCICallers: запрос к :79 мимо транспорта ушёл бы без токена (W
    /// «obsoleted unauthenticated» на 5.2), без SCGI-обхода 5.01.C.9 и мимо очереди.
    /// SCGI-сокет — тот же RCI (обход 5.01.C.9): прямое подключение к нему тоже мимо очереди.
    /// `UnixStream::connect` — ещё и у шины (свой сокет событий, не RCI); `TcpStream` и
    /// клиент hyper — ещё и у `awgm-core api` (HTTP ядра) и у входа (`/auth` веб-сервера роутера); `UnixStream` и клиент hyper — у
    /// прокси модулей (сокет модуля). `TcpStream` там — принятое соединение клиента: сам прокси по
    /// TCP не подключается. `awgm_net` открывает TCP сам; он, клиент hyper и адреса `http://` — ещё у
    /// проверки туннеля: её сокеты привязаны к его интерфейсу, а RCI — на loopback.
    #[test]
    fn rci_only_transport_connects_to_79() {
        let (mut found, mut saw_transport, mut saw_scgi) = (Vec::new(), false, false);
        for (rel, code) in crate::testutil::prod_sources() {
            for needle in ["TcpStream", "hyper::client", "LOCALHOST, 79)", "\"http://", "ndm.scgi.socket", "UnixStream::connect", "awgm_net::"] {
                if !code.contains(needle) {
                    continue;
                }
                match (rel.as_str(), needle) {
                    ("ndms/transport.rs", _) => saw_transport = true,
                    ("ndms/scgi.rs", "UnixStream::connect") => saw_scgi = true,
                    ("ndms/bus.rs", "UnixStream::connect") => {}
                    // `awgm-core api` — клиент HTTP API ядра (`--listen`, только loopback), не RCI.
                    ("apiclient.rs", "TcpStream" | "hyper::client") => {}
                    // Вход паролем роутера — его веб-сервер, `/auth`, не RCI.
                    ("auth/router.rs", "TcpStream" | "hyper::client") => {}
                    // Прокси `/api/m/*` — сокет модуля, не RCI.
                    ("module/proxy.rs", "UnixStream::connect" | "hyper::client") => {}
                    // Принятые соединения панели и входа.
                    ("module/proxy.rs" | "conn.rs" | "sys/accept.rs", "TcpStream") if !code.contains("TcpStream::connect") => {}
                    // Вход — цели модулей: сокет или порт из их заявок, не RCI.
                    ("ingress.rs", "UnixStream::connect" | "hyper::client" | "TcpStream") => {}
                    // Проба туннеля — всегда из его интерфейса: до RCI на loopback ей не дойти.
                    ("tunnel/probe.rs", "hyper::client" | "awgm_net::" | "\"http://") => {}
                    _ => found.push((rel.clone(), needle)),
                }
            }
        }
        assert!(saw_transport && saw_scgi, "сканер не видит транспорт или SCGI");
        assert!(found.is_empty(), "соединение с RCI мимо транспорта: {found:?}");
    }
}
