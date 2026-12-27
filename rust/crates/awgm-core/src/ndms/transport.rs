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
pub(in crate::ndms) mod tests;
