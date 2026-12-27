//! Шина событий ndm (ADR-0012): из неё нужен только `ConfigurationSaved` — конец нашего
//! сохранения (rci B11). Подписки в протоколе нет: подключённый клиент получает все
//! широковещательные события; поздний клиент истории не получает, переподключившийся
//! теряет события промежутка.

use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

pub const BUS_SOCKET: &str = "/var/run/ndm.event.socket";
pub const BUS_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// Класс события «конфигурация записана во флеш»: приходит в момент строки
/// `configuration saved` журнала ndm, и при неизменном содержимом тоже.
const CLASS_SAVED: &str = "Event::Type::ConfigurationSaved";
/// Потолок строки кадра. Самое длинное, что видел стенд, — known-host Neighbour (49 байт);
/// длина больше — порванный поток или не тот протокол.
const MAX_STRING: u32 = 64 << 10;
/// Потолок недочитанного документа: разбор идёт по буферу, и без потолка рассинхрон,
/// не задевший границу строки, копил бы буфер без конца. Документы на стенде — сотни байт.
const MAX_DOC: usize = 1 << 20;
/// Ёмкость канала подписчиков: события сохранения редки (одно на полёт), отставший
/// подписчик получит `Lagged`, а не остановит чтение шины.
const SUBSCRIBERS_CAP: usize = 16;

/// Кадр шины (libndm-1.1.30 core.c:567-775): поток без длины кадра; шаг — байт
/// ctrl<<6|type, у NODE/ATTR/SIBL следом две строки (name, value), у END данных нет.
const CTRL_NODE: u8 = 0;
const CTRL_ATTR: u8 = 1;
const CTRL_SIBL: u8 = 2;
const CTRL_END: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SavedEvent {
    /// Uptime ndm, с — тот же домен часов, что `/proc/uptime`.
    pub raise_time: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusState {
    Up,
    Down,
}

#[derive(Debug, thiserror::Error)]
pub(in crate::ndms) enum BusError {
    /// `UnexpectedEof` — документ ещё не дошёл целиком.
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("строка {0} байт больше {MAX_STRING}")]
    Oversized(u32),
    #[error("{what} на глубине {depth}")]
    Depth { what: &'static str, depth: usize },
}

/// Один документ шины целиком: класс и raise_time корневого `event`. Автомат по глубине:
/// DOCUMENT — уровень 1, `event` — уровень 2; документ кончен, когда END возвращает
/// глубину к 1 (у листового события END один, у события с детьми — по одному на
/// последнего ребёнка каждого уровня плюс корень). Атрибуты берутся только с узла
/// уровня 2. Тип узла на разбор не влияет: строки есть у любого NODE/ATTR/SIBL, поэтому
/// неизвестный тип рассинхрона не даёт. Ошибка, кроме `UnexpectedEof`, — поток не
/// синхронизировать, только переподключаться.
pub(in crate::ndms) fn parse_next(r: &mut impl BufRead) -> Result<(String, f64), BusError> {
    let mut class = String::new();
    let mut raise = 0.0;
    let mut depth = 0usize;
    let mut is_event = false;
    loop {
        let mut b = [0u8; 1];
        r.read_exact(&mut b)?;
        let ctrl = b[0] >> 6;
        if ctrl == CTRL_END {
            if depth < 2 {
                return Err(BusError::Depth { what: "END", depth });
            }
            depth -= 1;
            if depth == 1 {
                return Ok((class, raise));
            }
            continue;
        }
        let name = read_str(r)?;
        let value = read_str(r)?;
        match ctrl {
            CTRL_NODE => {
                depth += 1;
                if depth == 2 {
                    is_event = name == "event";
                }
            }
            CTRL_SIBL => {
                if depth < 2 {
                    return Err(BusError::Depth { what: "SIBL", depth });
                }
                if depth == 2 {
                    is_event = name == "event";
                }
            }
            CTRL_ATTR if depth == 2 && is_event => match name.as_str() {
                "class" => class = value,
                // Нечисловое — 0: такое событие не закроет ни один полёт сохранения
                // (raise ≥ t0 > 0), то есть fail-closed.
                "raise_time" => raise = value.parse().unwrap_or(0.0),
                _ => {}
            },
            _ => {}
        }
    }
}

fn read_str(r: &mut impl BufRead) -> Result<String, BusError> {
    let mut l = [0u8; 4];
    r.read_exact(&mut l)?;
    let n = u32::from_be_bytes(l);
    if n > MAX_STRING {
        return Err(BusError::Oversized(n));
    }
    // Через take: память растёт по пришедшим байтам, а не по заявленной длине.
    let mut buf = Vec::new();
    r.take(u64::from(n)).read_to_end(&mut buf)?;
    if buf.len() < n as usize {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Клиент шины. Повторов по таймеру нет (ADR-0012): подключение при старте — одна
/// попытка; обрыв или ошибка разбора — одна немедленная попытка; не вышло — `Down`, и
/// дальше только `reconnect()` (его зовёт сохранение в начале каждого полёта).
#[derive(Clone)]
pub struct Bus {
    events: broadcast::Sender<SavedEvent>,
    state: watch::Receiver<BusState>,
    reconnects: mpsc::UnboundedSender<oneshot::Sender<BusState>>,
}

/// Запускает задачу-читателя (нужен tokio-рантайм). Задача живёт, пока жив хоть один
/// клон `Bus`.
pub fn spawn(path: PathBuf) -> Bus {
    let (events, _) = broadcast::channel(SUBSCRIBERS_CAP);
    let (state_tx, state) = watch::channel(BusState::Down);
    let (reconnects, mut rx) = mpsc::unbounded_channel::<oneshot::Sender<BusState>>();
    let tx = events.clone();
    tokio::spawn(async move {
        let mut conn = connect(&path).await;
        // Недочитанный документ живёт здесь, а не в `read_events`: `select!` отменяет её
        // на каждом `reconnect()` при `Up`, и хвост документа не должен теряться.
        let mut buf = Vec::new();
        // Текущее соединение дало хоть один целый документ (любого класса). Без него
        // немедленная попытка не положена: ndm, принимающий и сразу закрывающий (или шлющий
        // неразбираемое), иначе дал бы цикл обрыв → попытка без пауз (ADR-0012: одна
        // попытка на обрыв, а не на каждое пустое соединение).
        let mut delivered = false;
        loop {
            publish(&state_tx, &conn);
            let Some(stream) = conn.as_mut() else {
                // Down: ждём причину.
                let Some(reply) = rx.recv().await else { return };
                conn = connect(&path).await;
                // До ответа: вызывающий, получив Up, видит Up и в `state()`.
                let now = publish(&state_tx, &conn);
                let _ = reply.send(now);
                continue;
            };
            tokio::select! {
                why = read_events(stream, &mut buf, &mut delivered, &tx) => {
                    // Новый Vec, а не clear: буфер мог дорасти до MAX_DOC — не держать его всю жизнь.
                    buf = Vec::new();
                    if std::mem::take(&mut delivered) {
                        crate::log::warn(format_args!("шина ndm: {why}; переподключение"));
                        conn = connect(&path).await;
                    } else {
                        crate::log::warn(format_args!("шина ndm: {why}; соединение не дало ни одного документа — ждём reconnect()"));
                        conn = None;
                    }
                }
                r = rx.recv() => match r {
                    Some(reply) => { let _ = reply.send(BusState::Up); }
                    None => return,
                },
            }
        }
    });
    Bus { events, state, reconnects }
}

impl Bus {
    pub fn subscribe(&self) -> broadcast::Receiver<SavedEvent> {
        self.events.subscribe()
    }

    pub fn state(&self) -> watch::Receiver<BusState> {
        self.state.clone()
    }

    /// `Down` — одна попытка подключения; `Up` — ничего. Ответ — состояние после.
    pub async fn reconnect(&self) -> BusState {
        let (reply, answer) = oneshot::channel();
        if self.reconnects.send(reply).is_err() {
            return BusState::Down;
        }
        answer.await.unwrap_or(BusState::Down)
    }
}

/// Публикует только переходы: `changed()` у подписчиков не должен срабатывать на
/// `reconnect()` при `Up`.
fn publish(state_tx: &watch::Sender<BusState>, conn: &Option<UnixStream>) -> BusState {
    let now = if conn.is_some() { BusState::Up } else { BusState::Down };
    state_tx.send_if_modified(|s| std::mem::replace(s, now) != now);
    now
}

/// Одна попытка подключения; неудача — в журнал.
async fn connect(path: &Path) -> Option<UnixStream> {
    match tokio::time::timeout(BUS_CONNECT_TIMEOUT, UnixStream::connect(path)).await {
        Ok(Ok(s)) => Some(s),
        Ok(Err(e)) => {
            crate::log::warn(format_args!("шина ndm: подключение {}: {e}", path.display()));
            None
        }
        Err(_) => {
            crate::log::warn(format_args!("шина ndm: подключение {}: нет ответа за {BUS_CONNECT_TIMEOUT:?}", path.display()));
            None
        }
    }
}

/// Читает документы, пока поток цел; наружу — только `ConfigurationSaved`. Возвращает
/// причину обрыва. Отменяема: ждёт только в `read_buf` (cancel-safe), разбор синхронный,
/// недочитанное остаётся в `buf` вызывающего. `delivered` — разобран хоть один документ.
async fn read_events(
    stream: &mut UnixStream,
    buf: &mut Vec<u8>,
    delivered: &mut bool,
    tx: &broadcast::Sender<SavedEvent>,
) -> String {
    loop {
        match stream.read_buf(buf).await {
            Ok(0) => return "соединение закрыто".to_owned(),
            Ok(_) => {}
            Err(e) => return e.to_string(),
        }
        loop {
            let mut rest = &buf[..];
            match parse_next(&mut rest) {
                Ok((class, raise_time)) => {
                    let used = buf.len() - rest.len();
                    buf.drain(..used);
                    *delivered = true;
                    if class == CLASS_SAVED {
                        // Нет подписчиков — событие никому не нужно.
                        let _ = tx.send(SavedEvent { raise_time });
                    }
                }
                Err(BusError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => return e.to_string(),
            }
        }
        if buf.len() > MAX_DOC {
            return format!("документ больше {MAX_DOC} байт");
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
