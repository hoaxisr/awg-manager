//! API модуля за прокси ядра: соединение окна с сеансом — WebSocket `GET /api/m/terminal/ws` — и
//! `POST /api/m/terminal/close` (B17, B24–B29, B31).

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use axum::response::Response;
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
        .route(CLOSE_PATH, post(close));
    let app = same_version(refusals(app)).with_state(St { hub, net, conns: conns.clone() });
    (app, conns)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseIn {
    sid: String,
    client: String,
}

/// B17. `Content-Type` — любой: `sendBeacon` шлёт строку как `text/plain`. Присланного в `message` нет (B33).
async fn close(State(st): State<St>, body: Result<Bytes, BytesRejection>) -> Result<StatusCode, Fail> {
    let Some(CloseIn { sid, client }) = body.ok().and_then(|b| serde_json::from_slice(&b).ok()) else {
        return Err(Fail::common(Code::InvalidBody, r#"тело — {"sid":"…","client":"…"}"#));
    };
    st.hub.close(&sid, &client).await;
    Ok(StatusCode::NO_CONTENT)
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

async fn open(State(st): State<St>, RawQuery(query): RawQuery, up: Result<WebSocketUpgrade, WebSocketUpgradeRejection>) -> Result<Response, Fail> {
    let Some(attach) = attach(query.as_deref().unwrap_or_default()) else {
        return Err(Fail::common(Code::InvalidBody, "client — 8…64 символа A-Z, a-z, 0-9, _ и -"));
    };
    let up = up.map_err(|e| Fail::common(Code::InvalidBody, e.body_text()))?;
    // Со счёта соединение снимается вместе с задачей — и когда рукопожатие не кончилось.
    let live = st.conns.0.subscribe();
    let answer = up
        .max_frame_size(FRAME_MAX)
        .max_message_size(FRAME_MAX)
        // По умолчанию 128 КиБ, и столько же обнуляется на каждое чтение.
        .read_buffer_size(4096)
        .on_upgrade(move |socket| async move {
            serve(st.hub, st.net, attach, socket).await;
            drop(live);
        });
    Ok(answer)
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
pub mod tests;
