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
pub(crate) mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use std::path::Path;
    use tokio::io::AsyncWriteExt;
    use tokio::net::{UnixListener, UnixStream};
    use tokio::task::JoinHandle;
    use tokio::time::Instant;

    const SAVED: &str = "Event::Type::ConfigurationSaved";

    // Кадры шины в форме libndm (К48): байт ctrl<<6|type, у NODE/ATTR/SIBL — две строки
    // u32 BE + байты, у END данных нет. Фикстуры — дословно из ndmbus_test.go.
    const NODE: u8 = 0;
    const ATTR: u8 = 1;
    const SIBL: u8 = 2;
    const END: u8 = 3;

    fn node(b: &mut Vec<u8>, ctrl: u8, typ: u8, name: &str, value: &str) {
        b.push(ctrl << 6 | typ);
        for s in [name, value] {
            b.extend_from_slice(&(s.len() as u32).to_be_bytes());
            b.extend_from_slice(s.as_bytes());
        }
    }

    fn end(b: &mut Vec<u8>) {
        b.push(END << 6);
    }

    /// Документ ConfigurationSaved как в ev-save.bin (стенд 06.10): один END.
    fn saved_doc(b: &mut Vec<u8>, raise: &str) {
        node(b, NODE, 0, "", "");
        node(b, NODE, 1, "event", "");
        node(b, ATTR, 0, "class", SAVED);
        node(b, ATTR, 0, "raise_time", raise);
        end(b);
    }

    /// Документ с детьми, как Neighbour в ev-save.bin: ребёнок, SIBL-соседи, END
    /// последнего ребёнка и END корня.
    fn neighbour_doc(b: &mut Vec<u8>) {
        node(b, NODE, 0, "", "");
        node(b, NODE, 1, "event", "");
        node(b, ATTR, 0, "class", "Event::Type::Neighbour");
        node(b, ATTR, 0, "raise_time", "536455.934069");
        node(b, NODE, 1, "action", "update");
        node(b, SIBL, 1, "update", "unknown");
        node(b, SIBL, 1, "entry-id", "26");
        end(b);
        end(b);
    }

    // Первый документ ev-save.bin и следующий байт 00 — ровно одно событие.
    // Мутация: документ кончается вторым END → событие не разобрано, красный.
    #[test]
    fn rci_bus_leaf_event_parsed() {
        let raw: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\
            \x01\x00\x00\x00\x05event\x00\x00\x00\x00\
            \x40\x00\x00\x00\x05class\x00\x00\x00\x1fEvent::Type::ConfigurationSaved\
            \x40\x00\x00\x00\x0araise_time\x00\x00\x00\x0d536449.859563\
            \xc0\x00";
        let mut r = raw;
        assert_eq!(parse_next(&mut r).unwrap(), (SAVED.to_owned(), 536449.859563));
        let second = parse_next(&mut r);
        assert!(second.is_err(), "второе событие из одного документа: {second:?}");
    }

    // Документ с детьми — одно событие, следующий документ разобран.
    // Мутация: первый END — конец документа → второй документ не разобран, красный.
    #[test]
    fn rci_bus_event_with_children_parsed() {
        let mut b = Vec::new();
        neighbour_doc(&mut b);
        saved_doc(&mut b, "536460.5");
        let mut r = &b[..];
        assert_eq!(parse_next(&mut r).unwrap(), ("Event::Type::Neighbour".to_owned(), 536455.934069));
        assert_eq!(parse_next(&mut r).unwrap(), (SAVED.to_owned(), 536460.5));
        assert!(r.is_empty());
    }

    // Узел неизвестного type несёт те же две строки — пропущен без рассинхрона.
    // Мутация: читать строки только у известных типов → рассинхрон, красный.
    #[test]
    fn rci_bus_unknown_node_type_keeps_sync() {
        let mut b = Vec::new();
        node(&mut b, NODE, 0, "", "");
        node(&mut b, NODE, 1, "event", "");
        node(&mut b, ATTR, 0, "class", "Event::Type::AuditLog");
        node(&mut b, NODE, 0x3f, "weird", "v");
        end(&mut b);
        end(&mut b);
        saved_doc(&mut b, "7.25");
        let mut r = &b[..];
        assert_eq!(parse_next(&mut r).unwrap().0, "Event::Type::AuditLog");
        assert_eq!(parse_next(&mut r).unwrap(), (SAVED.to_owned(), 7.25));
    }

    // Длина строки сверх 64 КиБ — ошибка протокола до чтения тела (поток кончился раньше:
    // без границы была бы UnexpectedEof). Мутация: снять границу → красный.
    #[test]
    fn rci_bus_oversized_string_is_error() {
        let mut r: &[u8] = &[0x00, 0x80, 0x00, 0x00, 0x00];
        let e = parse_next(&mut r).unwrap_err();
        assert!(e.to_string().contains("больше"), "{e:?}");
    }

    /// Путь сокета в своём временном каталоге: каталог (с сокетом) сносится, когда тест
    /// отпускает `TmpDir`, — держать его до конца теста.
    pub(crate) fn sock_path() -> (TmpDir, PathBuf) {
        let d = TmpDir::new("bus");
        let p = d.join("bus.sock");
        (d, p)
    }

    /// Фейк сокета шины: каждое принятое соединение уходит в канал (счётчик accept'ов).
    pub(crate) fn listen(path: &Path) -> (mpsc::UnboundedReceiver<UnixStream>, JoinHandle<()>) {
        let _ = std::fs::remove_file(path);
        let l = UnixListener::bind(path).unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                if tx.send(s).is_err() {
                    return;
                }
            }
        });
        (rx, task)
    }

    /// Слушателя нет: задача снята (сокет закрыт), файл удалён.
    pub(in crate::ndms) async fn unlisten(path: &Path, task: JoinHandle<()>) {
        task.abort();
        let _ = task.await;
        let _ = std::fs::remove_file(path);
    }

    /// Обрыв со стороны ndm. Через `shutdown`, а не `drop`: close() снимает сокет, только
    /// когда закрыта последняя копия fd, а копии всех fd процесса держит любой дочерний
    /// процесс, порождённый параллельным тестом, — до своего exec. EOF тогда приходит
    /// позже, и время на паузе успевает уйти к границе `within`. `shutdown` действует на
    /// сам сокет: читатель видит EOF сразу.
    pub(in crate::ndms) async fn hang_up(mut c: UnixStream) {
        c.shutdown().await.unwrap();
    }

    pub(crate) async fn send_saved(c: &mut UnixStream, raise: &str) {
        let mut d = Vec::new();
        saved_doc(&mut d, raise);
        c.write_all(&d).await.unwrap();
    }

    async fn wait(bus: &Bus, s: BusState) {
        within(bus.state().wait_for(|v| *v == s)).await.unwrap();
    }

    /// Ожидание в тесте с границей: на паузе время доходит до неё, только когда ждать
    /// больше нечего, — неверная реализация даёт красный, а не зависший тест.
    async fn within<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(30), f).await.expect("не дождались")
    }

    #[tokio::test(start_paused = true)]
    async fn rci_bus_other_classes_not_published() {
        let (_d, path) = sock_path();
        let (mut acc, l) = listen(&path);
        let bus = spawn(path.clone());
        let mut sub = bus.subscribe();
        let mut c = within(acc.recv()).await.unwrap();
        let mut d = Vec::new();
        neighbour_doc(&mut d);
        saved_doc(&mut d, "7.25");
        c.write_all(&d).await.unwrap();
        assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 7.25 });
        assert!(sub.try_recv().is_err());
        unlisten(&path, l).await;
    }

    // Документ, разрезанный между чтениями, разбирается целиком, когда дошёл хвост, — и
    // `reconnect()` при `Up` между половинами голову не теряет (отмена чтения в select!).
    #[tokio::test(start_paused = true)]
    async fn rci_bus_document_split_across_reads() {
        let (_d, path) = sock_path();
        let (mut acc, l) = listen(&path);
        let bus = spawn(path.clone());
        let mut sub = bus.subscribe();
        let mut c = within(acc.recv()).await.unwrap();
        let mut d = Vec::new();
        saved_doc(&mut d, "1.5");
        let (head, tail) = d.split_at(d.len() / 2);
        c.write_all(head).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(sub.try_recv().is_err());
        assert_eq!(bus.reconnect().await, BusState::Up);
        c.write_all(tail).await.unwrap();
        assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 1.5 });
        assert_eq!(*bus.state().borrow(), BusState::Up);
        unlisten(&path, l).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_bus_one_immediate_reconnect_on_break() {
        let (_d, path) = sock_path();
        let (mut acc, l) = listen(&path);
        let bus = spawn(path.clone());
        let mut sub = bus.subscribe();
        let mut c1 = within(acc.recv()).await.unwrap();
        wait(&bus, BusState::Up).await;
        // Соединение дало документ — немедленная попытка положена.
        send_saved(&mut c1, "1").await;
        assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 1.0 });
        let t0 = Instant::now();
        hang_up(c1).await;
        let mut c2 = within(acc.recv()).await.unwrap();
        // Время на паузе двигается только к сроку таймера: пауза перед попыткой сдвинула бы его.
        assert_eq!(t0.elapsed(), Duration::ZERO);
        send_saved(&mut c2, "42.5").await;
        assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 42.5 });
        assert_eq!(*bus.state().borrow(), BusState::Up);
        assert!(acc.try_recv().is_err(), "лишний accept");
        unlisten(&path, l).await;
    }

    // [мутация] Повтор по таймеру после неудачной попытки → accept через 10 мин, красный.
    #[tokio::test(start_paused = true)]
    async fn rci_bus_failed_reconnect_goes_down_no_retry() {
        let (_d, path) = sock_path();
        let (mut acc, l) = listen(&path);
        let bus = spawn(path.clone());
        let mut sub = bus.subscribe();
        let mut c1 = within(acc.recv()).await.unwrap();
        wait(&bus, BusState::Up).await;
        send_saved(&mut c1, "1").await;
        within(sub.recv()).await.unwrap();
        unlisten(&path, l).await;
        hang_up(c1).await;
        wait(&bus, BusState::Down).await;
        let (mut acc2, l2) = listen(&path);
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(acc2.try_recv().is_err(), "переподключение без причины");
        assert_eq!(*bus.state().borrow(), BusState::Down);
        unlisten(&path, l2).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_bus_reconnect_on_demand() {
        let (_d, path) = sock_path();
        let bus = spawn(path.clone());
        let mut sub = bus.subscribe();
        // Стартовая попытка в отсутствующий сокет кончается сразу.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*bus.state().borrow(), BusState::Down);
        let (mut acc, l) = listen(&path);
        assert_eq!(bus.reconnect().await, BusState::Up);
        // Состояние опубликовано до ответа вызывающему.
        assert_eq!(*bus.state().borrow(), BusState::Up);
        let mut c = within(acc.recv()).await.unwrap();
        send_saved(&mut c, "9.5").await;
        assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 9.5 });
        // Шина Up — reconnect ничего не делает.
        assert_eq!(bus.reconnect().await, BusState::Up);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(acc.try_recv().is_err(), "reconnect при Up подключился заново");
        unlisten(&path, l).await;
        hang_up(c).await;
        wait(&bus, BusState::Down).await;
        // Подключение к удалённому файлу отказывает сразу: проверяется только «не дольше
        // срока», ветка таймаута подключения (сокет есть, но не принимает) здесь не задета.
        let t0 = Instant::now();
        assert_eq!(bus.reconnect().await, BusState::Down);
        assert!(t0.elapsed() <= BUS_CONNECT_TIMEOUT, "{:?}", t0.elapsed());
        assert_eq!(*bus.state().borrow(), BusState::Down);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_bus_absent_socket_at_start_is_down() {
        let (_d, path) = sock_path();
        let _ = std::fs::remove_file(&path);
        let bus = spawn(path.clone());
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*bus.state().borrow(), BusState::Down);
        let (mut acc, l) = listen(&path);
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(acc.try_recv().is_err(), "попытка сверх одной");
        assert_eq!(*bus.state().borrow(), BusState::Down);
        unlisten(&path, l).await;
    }

    // [мутация] Немедленная попытка — только если оборвавшееся соединение дало документ:
    // ndm, принимающий и сразу закрывающий, иначе дал бы цикл без пауз. Ровно 2 accept'а.
    #[tokio::test(start_paused = true)]
    async fn rci_bus_reconnect_without_progress_goes_down() {
        let (_d, path) = sock_path();
        let (mut acc, l) = listen(&path);
        let bus = spawn(path.clone());
        let mut sub = bus.subscribe();
        let mut c1 = within(acc.recv()).await.unwrap();
        send_saved(&mut c1, "1").await;
        within(sub.recv()).await.unwrap();
        hang_up(c1).await;
        hang_up(within(acc.recv()).await.unwrap()).await;
        wait(&bus, BusState::Down).await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(acc.try_recv().is_err(), "переподключение без документа");
        assert_eq!(*bus.state().borrow(), BusState::Down);
        unlisten(&path, l).await;
    }

    // [мутация] То же для неразбираемого кадра: второй обрыв без документа — Down, не цикл.
    #[tokio::test(start_paused = true)]
    async fn rci_bus_unparsable_frames_go_down() {
        const GARBAGE: &[u8] = &[0x00, 0x80, 0x00, 0x00, 0x00];
        let (_d, path) = sock_path();
        let (mut acc, l) = listen(&path);
        let bus = spawn(path.clone());
        let mut sub = bus.subscribe();
        let mut c1 = within(acc.recv()).await.unwrap();
        send_saved(&mut c1, "1").await;
        within(sub.recv()).await.unwrap();
        c1.write_all(GARBAGE).await.unwrap();
        let mut c2 = within(acc.recv()).await.unwrap();
        c2.write_all(GARBAGE).await.unwrap();
        wait(&bus, BusState::Down).await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(acc.try_recv().is_err(), "переподключение без документа");
        drop((c1, c2));
        unlisten(&path, l).await;
    }
}
