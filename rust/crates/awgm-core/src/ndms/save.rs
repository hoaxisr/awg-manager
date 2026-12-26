//! Сохранение конфигурации NDMS во флеш (rci B9, B11; ADR-0012). Правки склеиваются в
//! одно сохранение; сохранение в полёте одно; конец полёта — событие `ConfigurationSaved`
//! шины ndm, а не ответ POST. Пока полёт открыт, снос записи ждёт (D-N3).

mod edit_hold;

use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep_until};

use super::bus::{Bus, BusState};
use super::transport::Rci;
use super::write::{post_checked, tolerate_none};
use crate::sys::procfs;

/// Окно склейки: полёт — через 3 с после последнего заказа…
pub const SAVE_WINDOW: Duration = Duration::from_secs(3);
/// …но не позже 10 с от первого заказа окна.
pub const SAVE_MAX_WAIT: Duration = Duration::from_secs(10);
/// Потолок полёта при подключённой шине: событие потеряно — полёт закрывается с записью
/// в журнал. Запись по стенду 4–10 с (К42), под нагрузкой событие +4,3–6,9 с от POST.
pub const SAVE_EVENT_CAP: Duration = Duration::from_secs(30);
/// Полёт без сигнала (шины нет, оборвалась, uptime не прочитан): верхняя граница
/// записи по стенду (К42), считается от открытия полёта.
pub const SAVE_FALLBACK: Duration = Duration::from_secs(10);
/// Наше сохранение — не раньше 5 с после сноса записи: проход сохранения ≤~4 с после
/// `removed` ловит недоразобранную запись (D-N3, dn3-round2-evidence §3). Сигнала
/// «снятая запись разобрана» нет — это эвристика стенда.
pub const SAVE_AFTER_REMOVAL: Duration = Duration::from_secs(5);
/// Разрешение `/proc/uptime` (сотые): t0 усечён вниз до тика, POST лежит в
/// [t0, t0+тик). Событие внутри тика может быть чужим сохранением, законченным до
/// нашего POST, — полёт закрывает только raise ≥ t0+тик (F595 L2).
pub const UPTIME_TICK: f64 = 0.01;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveStatus {
    Idle,
    Pending,
    Saving,
    Failed(String),
}

/// Чем закрыт последний успешный полёт: событием `ConfigurationSaved` (`event`), потолком
/// ожидания события (`cap`) или границей без сигнала (`fallback`). Читает CLI стенда.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveClose {
    Event,
    Cap,
    Fallback,
}

impl std::fmt::Display for SaveClose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SaveClose::Event => "event",
            SaveClose::Cap => "cap",
            SaveClose::Fallback => "fallback",
        })
    }
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("сохранение конфигурации: {0}")]
pub struct SaveError(pub String);

enum Cmd {
    Request,
    Hold(oneshot::Sender<()>),
    /// Ответ — нет ли полёта; удержание взято в любом случае.
    TryHold(oneshot::Sender<bool>),
    /// Пауза до следующего сохранения.
    Release(Duration),
    Flush(oneshot::Sender<Result<(), SaveError>>),
}

/// Координатор сохранения. Состояние — у одной задачи-владельца; ручки шлют ей команды.
#[derive(Clone)]
pub struct Saver {
    cmds: mpsc::UnboundedSender<Cmd>,
    status: watch::Receiver<SaveStatus>,
    closed: watch::Receiver<Option<SaveClose>>,
}

/// Удержание сохранения на время сноса записи: пока живо, полёт не стартует; после
/// `drop` — пауза `SAVE_AFTER_REMOVAL` до следующего сохранения.
///
/// Контракт для P3: `drop` значит «снос состоялся» — пауза берётся на каждом `drop`,
/// даже если `no interface` не ушёл (удержание этого не знает; ошибиться в эту сторону
/// безопасно — D-N3). Держать удержание только на время сноса: пока оно живо, и
/// `flush()` при остановке ждёт.
pub struct RemovalHold {
    cmds: mpsc::UnboundedSender<Cmd>,
}

impl Drop for RemovalHold {
    fn drop(&mut self) {
        // Задача-владелец живёт, пока жив хоть один отправитель, — включая этот.
        let _ = self.cmds.send(Cmd::Release(SAVE_AFTER_REMOVAL));
    }
}

/// uptime ядра из `/proc/uptime` (первое поле) — тот же домен часов, что `raise_time`
/// шины. procfs — память ядра, не флеш: блокирующее чтение мгновенно.
pub fn read_uptime() -> Option<f64> {
    procfs::parse_uptime(&std::fs::read_to_string("/proc/uptime").ok()?)
}

/// Заказы, ещё не покрытые полётом.
struct Batch {
    first: Instant,
    last: Instant,
    /// `flush()`: стартовать, не дожидаясь окна.
    now: bool,
}

impl Batch {
    fn due(&self) -> Instant {
        if self.now { self.first } else { (self.last + SAVE_WINDOW).min(self.first + SAVE_MAX_WAIT) }
    }
}

type Waiter = oneshot::Sender<Result<(), SaveError>>;

/// Запускает задачу-владельца (нужен tokio-рантайм). Задача живёт, пока жив хоть один
/// клон `Saver` или `RemovalHold`; заказ, не дождавшийся полёта к этому моменту,
/// теряется — остановка обязана звать `flush()`.
pub fn spawn(rci: Rci, bus: Bus, uptime: fn() -> Option<f64>) -> Saver {
    let (cmds, mut rx) = mpsc::unbounded_channel();
    let (status_tx, status) = watch::channel(SaveStatus::Idle);
    let (closed_tx, closed) = watch::channel(None);
    tokio::spawn(async move {
        let mut batch: Option<Batch> = None;
        let mut holds = 0usize;
        let mut quiet_until: Option<Instant> = None;
        let mut flight = None;
        // Ждут конца текущего полёта: flush без нового заказа и удержания.
        let mut on_end: Vec<Waiter> = Vec::new();
        let mut hold_waiters: Vec<oneshot::Sender<()>> = Vec::new();
        // flush с заказом: ждут полёта, который этот заказ покроет.
        let mut on_next: Vec<Waiter> = Vec::new();
        // Последний полёт упал: его правки во флеш не попали. Повтора по таймеру нет, но
        // остановка (flush) сохраняет и без нового заказа — сохранение на любом исходе
        // записи (rci B2). Снимает только успешный полёт.
        let mut unsaved = false;
        // Отключение шины уже в журнале: W — одна на отключение, не на каждый полёт
        // (решение владельца 20.12); сбрасывается полётом, застающим шину подключённой.
        let bus_warned = Arc::new(AtomicBool::new(false));
        loop {
            let start_at = match &batch {
                Some(b) if flight.is_none() && holds == 0 => Some(b.due().max(quiet_until.unwrap_or(b.first))),
                _ => None,
            };
            if start_at.is_some_and(|at| at <= Instant::now()) {
                // Полёт покрывает все заказы до своего POST.
                batch = None;
                on_end.append(&mut on_next);
                status_tx.send_replace(SaveStatus::Saving);
                flight = Some(Box::pin(fly(rci.clone(), bus.clone(), uptime, bus_warned.clone())));
                continue;
            }
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    None => return,
                    Some(Cmd::Request) => {
                        let now = Instant::now();
                        match batch.as_mut() {
                            Some(b) => b.last = now,
                            None => batch = Some(Batch { first: now, last: now, now: false }),
                        }
                        if flight.is_none() {
                            status_tx.send_replace(SaveStatus::Pending);
                        }
                    }
                    Some(Cmd::Hold(reply)) => {
                        holds += 1;
                        if flight.is_some() {
                            hold_waiters.push(reply);
                        } else {
                            let _ = reply.send(());
                        }
                    }
                    Some(Cmd::TryHold(reply)) => {
                        holds += 1;
                        let _ = reply.send(flight.is_none());
                    }
                    Some(Cmd::Release(pause)) => {
                        holds = holds.saturating_sub(1);
                        // Идущую паузу после сноса короткая не обрывает.
                        quiet_until = quiet_until.max(Some(Instant::now() + pause));
                    }
                    Some(Cmd::Flush(reply)) => match batch.as_mut() {
                        Some(b) => {
                            b.now = true;
                            on_next.push(reply);
                        }
                        // Удержание без заказа (и взятое во время полёта) — снос в процессе и
                        // закажет сохранение: остановка ждёт удержание и паузу после сноса и
                        // сохраняет (как Go Flush/FlushPending). Раньше ветки полёта: его конец —
                        // ещё не конец сноса.
                        None if holds > 0 => {
                            let now = Instant::now();
                            batch = Some(Batch { first: now, last: now, now: true });
                            on_next.push(reply);
                        }
                        None if flight.is_some() => on_end.push(reply),
                        // После ветки полёта: идущий полёт покрывает правки упавшего и сам
                        // решит `unsaved`; иначе его успех дал бы лишний POST.
                        None if unsaved => {
                            let now = Instant::now();
                            batch = Some(Batch { first: now, last: now, now: true });
                            on_next.push(reply);
                        }
                        // F982: правок нет — флеш не трогаем.
                        None => { let _ = reply.send(Ok(())); }
                    },
                },
                r = async {
                    match flight.as_mut() {
                        Some(f) => f.await,
                        None => std::future::pending().await,
                    }
                } => {
                    flight = None;
                    // До ответов ждущим: после `flush()` причина уже читается.
                    if let Ok(c) = &r {
                        closed_tx.send_replace(Some(*c));
                    }
                    let r = r.map_err(SaveError).map(|_| ());
                    unsaved = r.is_err();
                    status_tx.send_replace(match &r {
                        Ok(()) if batch.is_some() => SaveStatus::Pending,
                        Ok(()) => SaveStatus::Idle,
                        Err(e) => {
                            // Без повтора (ADR-0012): следующий заказ пробует снова.
                            crate::log::error(e);
                            SaveStatus::Failed(e.0.clone())
                        }
                    });
                    for w in on_end.drain(..) {
                        let _ = w.send(r.clone());
                    }
                    for h in hold_waiters.drain(..) {
                        let _ = h.send(());
                    }
                }
                () = async {
                    match start_at {
                        Some(at) => sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => {}
            }
        }
    });
    Saver { cmds, status, closed }
}

/// Один полёт: POST сохранения и ожидание его конца. `Err` — текст отказа POST.
async fn fly(rci: Rci, bus: Bus, uptime: fn() -> Option<f64>, bus_warned: Arc<AtomicBool>) -> Result<SaveClose, String> {
    // Полёт — причина попытки подключения шины (ADR-0012). Верим ответу: `state()` мог
    // ещё не дойти до подписчика.
    let bus_up = bus.reconnect().await == BusState::Up;
    if bus_up {
        bus_warned.store(false, Ordering::Relaxed);
    }
    // Подписка до POST: событие нашей записи не должно пройти мимо.
    let mut events = bus.subscribe();
    let mut state = bus.state();
    let t0 = uptime();
    let opened = Instant::now();
    post_checked(&rci, &json!({"system":{"configuration":{"save":{}}}}), tolerate_none)
        .await
        .map_err(|e| e.to_string())?;
    match t0 {
        Some(t0) if bus_up => {
            let cap = sleep_until(opened + SAVE_EVENT_CAP);
            tokio::pin!(cap);
            let down = state.wait_for(|s| *s == BusState::Down);
            tokio::pin!(down);
            loop {
                tokio::select! {
                    ev = events.recv() => match ev {
                        Ok(e) if e.raise_time >= t0 + UPTIME_TICK => return Ok(SaveClose::Event),
                        // Сохранение, законченное до нашего POST.
                        Ok(_) => {}
                        // Отставание теряет события, возможно и наше, — дальше ждём потолок.
                        Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => {
                            crate::log::warn(format_args!("сохранение: шина ndm остановлена — конец через {SAVE_FALLBACK:?} от открытия"));
                            break;
                        }
                    },
                    _ = &mut down => {
                        // Событие промежутка потеряно: ndm не досылает. Это и есть запись
                        // об отключении — следующий полёт без шины её не повторяет.
                        bus_warned.store(true, Ordering::Relaxed);
                        crate::log::warn(format_args!("сохранение: шина ndm отключилась во время полёта — конец через {SAVE_FALLBACK:?} от открытия"));
                        break;
                    }
                    () = &mut cap => {
                        crate::log::warn(format_args!("сохранение: ConfigurationSaved не пришло за {SAVE_EVENT_CAP:?} — считается законченным"));
                        return Ok(SaveClose::Cap);
                    }
                }
            }
        }
        _ if !bus_up => {
            if !bus_warned.swap(true, Ordering::Relaxed) {
                crate::log::warn(format_args!(
                    "сохранение: шина ndm не подключена — конец каждого сохранения через {SAVE_FALLBACK:?} от открытия"
                ));
            }
        }
        // Шина есть, uptime нет: событие не отличить от чужого. procfs не читается — сбой
        // каждого полёта, пишется каждый раз.
        _ => crate::log::warn(format_args!("сохранение: uptime не прочитан — конец через {SAVE_FALLBACK:?} от открытия")),
    }
    sleep_until(opened + SAVE_FALLBACK).await;
    Ok(SaveClose::Fallback)
}

impl Saver {
    /// Заказ сохранения; не блокирует.
    pub fn request(&self) {
        let _ = self.cmds.send(Cmd::Request);
    }

    /// Ждёт конца текущего полёта; новый полёт не стартует, пока жив `RemovalHold`.
    pub async fn hold_for_removal(&self) -> RemovalHold {
        let (reply, done) = oneshot::channel();
        let _ = self.cmds.send(Cmd::Hold(reply));
        // Удержание создано до ожидания: отменённый вызов снимает его своим `drop`.
        let hold = RemovalHold { cmds: self.cmds.clone() };
        let _ = done.await;
        hold
    }

    /// Для остановки. Новый полёт сразу (без окна, но после снятия удержаний и паузы
    /// сноса) и ожидание его конца — если есть заказ, живое удержание (снос в процессе)
    /// или последний полёт упал (`unsaved`, rci B2). Иначе — конец текущего полёта, а
    /// полёта нет — сразу `Ok`, флеш не трогается (F982). `Err` — полёт упал.
    pub async fn flush(&self) -> Result<(), SaveError> {
        let (reply, done) = oneshot::channel();
        if self.cmds.send(Cmd::Flush(reply)).is_err() {
            return Err(SaveError("координатор остановлен".to_owned()));
        }
        done.await.unwrap_or_else(|_| Err(SaveError("координатор остановлен".to_owned())))
    }

    /// Причина закрытия последнего успешного полёта; `None` — успешных ещё не было.
    pub fn last_close(&self) -> Option<SaveClose> {
        *self.closed.borrow()
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — P4 (статус сохранения в UI)"))]
    pub fn status(&self) -> watch::Receiver<SaveStatus> {
        self.status.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::bus::tests::{hang_up, listen, send_saved, sock_path, unlisten};
    use crate::testutil::TmpDir;
    use crate::ndms::bus::{self, BusState};
    use crate::ndms::transport::tests::{read_req, resp};
    use crate::ndms::transport::{self, RciConfig, Stage};
    use serde_json::Value;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use tokio::io::AsyncWriteExt;
    use tokio::net::{TcpListener, UnixStream};
    use tokio::task::JoinHandle;

    /// uptime перед POST в тестах: события считаются от него.
    const T0: f64 = 100.0;

    pub(super) fn up() -> Option<f64> {
        Some(T0)
    }

    fn no_up() -> Option<f64> {
        None
    }

    #[derive(Clone, Copy)]
    pub(super) enum Reply {
        Ok,
        After(Duration),
        StatusError,
        Silent,
    }

    /// Ответ NDMS с отказом, вложенным в дерево (форма B1).
    const SAVE_ERROR: &str =
        r#"{"system":{"configuration":{"save":{"status":[{"status":"error","code":"1","message":"flash busy"}]}}}}"#;

    /// Фейк RCI: каждый POST сохранения — момент приёма в канал; ответ задаёт `reply`.
    pub(super) struct FakeRci {
        pub(super) rci: Rci,
        pub(super) posts: mpsc::UnboundedReceiver<Instant>,
        reply: Arc<Mutex<Reply>>,
    }

    pub(super) async fn fake_rci(reply: Reply) -> FakeRci {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (tx, posts) = mpsc::unbounded_channel();
        let reply = Arc::new(Mutex::new(reply));
        let r = reply.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let (tx, r) = (tx.clone(), r.clone());
                tokio::spawn(async move {
                    while let Some((head, body)) = read_req(&mut s).await {
                        assert!(head.starts_with("post /rci/ http/1.1"), "{head}");
                        let body: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(body, json!({"system":{"configuration":{"save":{}}}}));
                        let _ = tx.send(Instant::now());
                        let mode = *r.lock().unwrap();
                        let text = match mode {
                            Reply::Ok => "{}",
                            Reply::After(d) => {
                                tokio::time::sleep(d).await;
                                "{}"
                            }
                            Reply::StatusError => SAVE_ERROR,
                            Reply::Silent => std::future::pending().await,
                        };
                        s.write_all(resp("200 OK", "", text).as_bytes()).await.unwrap();
                    }
                });
            }
        });
        FakeRci { rci: transport::spawn(RciConfig { addr, ..RciConfig::router() }), posts, reply }
    }

    /// Шина с подключённым фейком ndm: `conn` — наш конец соединения шины.
    struct UpBus {
        bus: Bus,
        conn: UnixStream,
        path: PathBuf,
        listener: JoinHandle<()>,
        _dir: TmpDir,
    }

    async fn up_bus() -> UpBus {
        let (dir, path) = sock_path();
        let (mut acc, listener) = listen(&path);
        let bus = bus::spawn(path.clone());
        let conn = within(acc.recv()).await.unwrap();
        within(bus.state().wait_for(|s| *s == BusState::Up)).await.unwrap();
        UpBus { bus, conn, path, listener, _dir: dir }
    }

    /// Шина без сокета: стартовая попытка и `reconnect()` отказывают — `Down`.
    pub(super) async fn down_bus() -> Bus {
        let (_d, path) = sock_path();
        let _ = std::fs::remove_file(&path);
        bus::spawn(path)
    }

    /// Ожидание с границей: на паузе время доходит до неё, только когда ждать больше
    /// нечего, — неверная реализация даёт красный, а не зависший тест.
    pub(super) async fn within<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(120), f).await.expect("не дождались")
    }

    async fn status(s: &mut watch::Receiver<SaveStatus>, f: impl FnMut(&SaveStatus) -> bool) -> Instant {
        within(s.wait_for(f)).await.unwrap();
        Instant::now()
    }

    fn idle(s: &SaveStatus) -> bool {
        *s == SaveStatus::Idle
    }

    fn failed(s: &SaveStatus) -> bool {
        matches!(s, SaveStatus::Failed(_))
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_coalesces_within_3s() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let start = Instant::now();
        for i in 0..5 {
            if i > 0 {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            saver.request();
        }
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - start, Duration::from_secs(7));
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "второй POST");
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_max_wait_10s() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let start = Instant::now();
        let s = saver.clone();
        let ticker = tokio::spawn(async move {
            loop {
                s.request();
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - start, Duration::from_secs(10));
        ticker.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_one_in_flight() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        saver.request();
        let first = within(f.posts.recv()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        saver.request();
        // Окно второго заказа кончается на 4-й секунде полёта; полёт открыт до 5-й.
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(f.posts.try_recv().is_err(), "второй POST во время полёта");
        send_saved(&mut b.conn, "102").await;
        // Конец первого полёта и старт второго — в один шаг (окно уже истекло).
        let second = within(f.posts.recv()).await.unwrap();
        assert_eq!(second - first, Duration::from_secs(5));
        unlisten(&b.path, b.listener).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_ends_on_saved_event_not_post_reply() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*st.borrow(), SaveStatus::Saving);
        send_saved(&mut b.conn, "104.5").await;
        let end = status(&mut st, idle).await;
        assert_eq!(end - post, Duration::from_secs(1));
        assert_eq!(saver.last_close(), Some(SaveClose::Event));
        unlisten(&b.path, b.listener).await;
    }

    // [мутация] Событие с raise в тике t0 — чужое сохранение, законченное до POST.
    #[tokio::test(start_paused = true)]
    async fn rci_b11_stale_event_does_not_close_flight() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        send_saved(&mut b.conn, "100.005").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(*st.borrow(), SaveStatus::Saving, "полёт закрыт чужим событием");
        send_saved(&mut b.conn, "102").await;
        let end = status(&mut st, idle).await;
        assert_eq!(end - post, Duration::from_secs(2));
        unlisten(&b.path, b.listener).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_cap_30s_without_event() {
        let mut f = fake_rci(Reply::Ok).await;
        let b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        let end = status(&mut st, idle).await;
        assert_eq!(end - post, SAVE_EVENT_CAP);
        assert_eq!(saver.last_close(), Some(SaveClose::Cap));
        assert_eq!(*b.bus.state().borrow(), BusState::Up);
        unlisten(&b.path, b.listener).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_no_bus_ends_10s_after_open() {
        let mut f = fake_rci(Reply::After(Duration::from_secs(4))).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        let end = status(&mut st, idle).await;
        assert_eq!(end - post, SAVE_FALLBACK);
        assert_eq!(saver.last_close(), Some(SaveClose::Fallback));
        assert_eq!(saver.last_close().unwrap().to_string(), "fallback");
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_no_uptime_ends_10s_after_open() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), no_up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        // Без t0 событие не отличить от чужого — полёт им не закрывается.
        tokio::time::sleep(Duration::from_secs(1)).await;
        send_saved(&mut b.conn, "5000").await;
        let end = status(&mut st, idle).await;
        assert_eq!(end - post, SAVE_FALLBACK);
        unlisten(&b.path, b.listener).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_bus_down_mid_flight_falls_back() {
        let mut f = fake_rci(Reply::Ok).await;
        let b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(3)).await;
        unlisten(&b.path, b.listener).await;
        hang_up(b.conn).await;
        within(b.bus.state().wait_for(|s| *s == BusState::Down)).await.unwrap();
        let end = status(&mut st, idle).await;
        assert_eq!(end - post, SAVE_FALLBACK);
        // Отключение уже записано (W «отключилась во время полёта»): следующий полёт без шины
        // его не повторяет. Мутация: без отметки в ветке `down` → 2 строки, красный.
        saver.request();
        within(saver.flush()).await.unwrap();
        let w: Vec<_> = crate::log::take_lines().into_iter().filter(|l| l.contains("сохранение: шина ndm")).collect();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("во время полёта"), "{w:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_flight_start_reconnects_bus() {
        let mut f = fake_rci(Reply::Ok).await;
        let (_d, path) = sock_path();
        let _ = std::fs::remove_file(&path);
        let bus = bus::spawn(path.clone());
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(*bus.state().borrow(), BusState::Down);
        let (mut acc, l) = listen(&path);
        let saver = spawn(f.rci.clone(), bus.clone(), up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        let mut c = within(acc.recv()).await.unwrap();
        assert_eq!(*bus.state().borrow(), BusState::Up);
        send_saved(&mut c, "103").await;
        let end = status(&mut st, idle).await;
        assert_eq!(end - post, Duration::ZERO);
        assert!(acc.try_recv().is_err(), "попытка сверх одной");
        unlisten(&path, l).await;
    }

    // Решение владельца 20.12: «шина не подключена» — одна W-строка на отключение, а не на
    // каждое сохранение; после подключения шины следующее отключение пишется снова.
    // Мутация: без гейта → 3 строки, красный; без сброса на подключении → 1 строка, красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b11_bus_down_warned_once_per_disconnect() {
        let mut f = fake_rci(Reply::Ok).await;
        let (_d, path) = sock_path();
        let _ = std::fs::remove_file(&path);
        let bus = bus::spawn(path.clone());
        let saver = spawn(f.rci.clone(), bus.clone(), up);
        let warns = || crate::log::take_lines().into_iter().filter(|l| l.contains("сохранение: шина ndm")).count();
        warns();
        for _ in 0..2 {
            saver.request();
            within(saver.flush()).await.unwrap();
            within(f.posts.recv()).await.unwrap();
        }
        assert_eq!(warns(), 1, "на каждое сохранение без шины");
        let (mut acc, l) = listen(&path);
        saver.request();
        let flush = tokio::spawn({
            let s = saver.clone();
            async move { s.flush().await }
        });
        within(f.posts.recv()).await.unwrap();
        let mut c = within(acc.recv()).await.unwrap();
        send_saved(&mut c, "103").await;
        within(flush).await.unwrap().unwrap();
        assert_eq!(warns(), 0, "при подключённой шине");
        unlisten(&path, l).await;
        hang_up(c).await;
        within(bus.state().wait_for(|s| *s == BusState::Down)).await.unwrap();
        for _ in 0..2 {
            saver.request();
            within(saver.flush()).await.unwrap();
            within(f.posts.recv()).await.unwrap();
        }
        assert_eq!(warns(), 1, "новое отключение после подключения");
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_post_transport_failure_no_retry_next_request_tries() {
        let mut f = fake_rci(Reply::Silent).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let mut st = saver.status();
        saver.request();
        within(f.posts.recv()).await.unwrap();
        status(&mut st, failed).await;
        match &*st.borrow() {
            // Срок ответа RCI (Timeout { stage: Reply }) — его текст и попадает в статус.
            SaveStatus::Failed(m) => assert!(m.ends_with(&Stage::Reply.to_string()), "{m}"),
            s => panic!("{s:?}"),
        }
        *f.reply.lock().unwrap() = Reply::Ok;
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert!(f.posts.try_recv().is_err(), "повтор без заказа");
        assert!(failed(&st.borrow()));
        saver.request();
        within(f.posts.recv()).await.unwrap();
        status(&mut st, idle).await;
    }

    // [мутация] Отказ во вложенном status — конец полёта сразу, а не ожидание события.
    #[tokio::test(start_paused = true)]
    async fn rci_b11_save_status_error_is_failed() {
        let mut f = fake_rci(Reply::StatusError).await;
        let b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        let mut st = saver.status();
        saver.request();
        let post = within(f.posts.recv()).await.unwrap();
        let end = status(&mut st, failed).await;
        assert_eq!(end - post, Duration::ZERO);
        match &*st.borrow() {
            SaveStatus::Failed(m) => assert!(m.contains("flash busy"), "{m}"),
            s => panic!("{s:?}"),
        }
        unlisten(&b.path, b.listener).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b9_no_save_during_removal_hold_then_5s_pause() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let hold = within(saver.hold_for_removal()).await;
        saver.request();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
        let released = Instant::now();
        drop(hold);
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - released, SAVE_AFTER_REMOVAL);
    }

    // Go TestSave_NestedHolds: отпускание внутреннего удержания при живом внешнем полёт не
    // запускает. Мутация: Release обнуляет счётчик → POST через 5 с после внутреннего, красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b9_nested_holds_inner_release_no_save() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let outer = within(saver.hold_for_removal()).await;
        let inner = within(saver.hold_for_removal()).await;
        saver.request();
        drop(inner);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "POST при живом внешнем удержании");
        let released = Instant::now();
        drop(outer);
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - released, SAVE_AFTER_REMOVAL);
    }

    // Go TestSavePayload_OnlyInCoordinator: сохранение мимо координатора — полёт, которого он
    // не видит (ни склейки, ни паузы после сноса, ни ожидания события).
    #[test]
    fn rci_b11_save_payload_only_in_coordinator() {
        let (mut found, mut saw_save) = (Vec::new(), false);
        for (rel, code) in crate::testutil::prod_sources() {
            let code: String = code.split_whitespace().collect();
            for needle in ["\"configuration\":{\"save\"", "configurationsave"] {
                if !code.contains(needle) {
                    continue;
                }
                match rel.as_str() {
                    "ndms/save.rs" => saw_save = true,
                    _ => found.push((rel.clone(), needle)),
                }
            }
        }
        assert!(saw_save, "сканер не видит save.rs");
        assert!(found.is_empty(), "сохранение мимо координатора: {found:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b9_hold_waits_for_flight_end() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        saver.request();
        within(f.posts.recv()).await.unwrap();
        let s = saver.clone();
        let hold = tokio::spawn(async move {
            let h = s.hold_for_removal().await;
            (Instant::now(), h)
        });
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!hold.is_finished(), "удержание прошло во время полёта");
        let sent = Instant::now();
        send_saved(&mut b.conn, "102").await;
        let (at, _h) = within(hold).await.unwrap();
        assert_eq!(at, sent);
        unlisten(&b.path, b.listener).await;
    }

    // [мутация] Удержание без заказа — не «нечего сохранять»: снос вот-вот закажет
    // сохранение, остановка ждёт удержание и паузу и сохраняет (Go FlushPending).
    #[tokio::test(start_paused = true)]
    async fn rci_b9_flush_with_live_hold_waits_and_saves() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let hold = within(saver.hold_for_removal()).await;
        let s = saver.clone();
        let flush = tokio::spawn(async move { s.flush().await });
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(!flush.is_finished(), "flush вернулся при живом удержании");
        assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
        let released = Instant::now();
        drop(hold);
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - released, SAVE_AFTER_REMOVAL);
        within(flush).await.unwrap().unwrap();
    }

    // [мутация] Удержание, заказанное во время полёта, держит и flush: конец полёта — ещё
    // не конец сноса (Go Flush ждёт holds == 0 и паузу).
    #[tokio::test(start_paused = true)]
    async fn rci_b9_flush_waits_hold_requested_mid_flight() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        saver.request();
        within(f.posts.recv()).await.unwrap();
        let s = saver.clone();
        let hold = tokio::spawn(async move { s.hold_for_removal().await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        let s = saver.clone();
        let flush = tokio::spawn(async move { s.flush().await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        send_saved(&mut b.conn, "102").await;
        let hold = within(hold).await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(!flush.is_finished(), "flush вернулся при живом удержании");
        assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
        let released = Instant::now();
        drop(hold);
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - released, SAVE_AFTER_REMOVAL);
        assert!(!flush.is_finished(), "flush вернулся до конца полёта");
        send_saved(&mut b.conn, "200").await;
        within(flush).await.unwrap().unwrap();
        assert!(f.posts.try_recv().is_err(), "лишний POST");
        unlisten(&b.path, b.listener).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b9_flush_with_order_waits_for_hold_and_pause() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let hold = within(saver.hold_for_removal()).await;
        saver.request();
        let s = saver.clone();
        let flush = tokio::spawn(async move { s.flush().await });
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "flush обошёл удержание");
        let released = Instant::now();
        drop(hold);
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - released, SAVE_AFTER_REMOVAL);
        within(flush).await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b9_flush_with_order_waits_for_running_pause() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let released = Instant::now();
        drop(within(saver.hold_for_removal()).await);
        tokio::time::sleep(Duration::from_secs(2)).await;
        saver.request();
        within(saver.flush()).await.unwrap();
        let at = within(f.posts.recv()).await.unwrap();
        assert_eq!(at - released, SAVE_AFTER_REMOVAL);
    }

    // [мутация] Отменённое ожидание удержания снимает его: иначе сохранения встали бы навсегда.
    #[tokio::test(start_paused = true)]
    async fn rci_b9_cancelled_hold_releases() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        saver.request();
        within(f.posts.recv()).await.unwrap();
        let s = saver.clone();
        let hold = tokio::spawn(async move { s.hold_for_removal().await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        hold.abort();
        let _ = hold.await;
        send_saved(&mut b.conn, "102").await;
        saver.request();
        within(f.posts.recv()).await.unwrap();
        unlisten(&b.path, b.listener).await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_flush_without_changes_is_noop() {
        let mut f = fake_rci(Reply::Ok).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let start = Instant::now();
        saver.flush().await.unwrap();
        assert_eq!(start.elapsed(), Duration::ZERO);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "POST без правок");
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_flush_starts_pending_and_waits_for_end() {
        let mut f = fake_rci(Reply::Ok).await;
        let mut b = up_bus().await;
        let saver = spawn(f.rci.clone(), b.bus.clone(), up);
        let start = Instant::now();
        saver.request();
        let s = saver.clone();
        let flush = tokio::spawn(async move { s.flush().await });
        let post = within(f.posts.recv()).await.unwrap();
        assert_eq!(post - start, Duration::ZERO, "flush ждал окна");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(!flush.is_finished(), "flush вернулся до конца полёта");
        send_saved(&mut b.conn, "102").await;
        within(flush).await.unwrap().unwrap();
        unlisten(&b.path, b.listener).await;
    }

    // [мутация] Правки упавшего полёта во флеш не попали: flush() при остановке шлёт
    // сохранение снова и без нового заказа (rci B2).
    #[tokio::test(start_paused = true)]
    async fn rci_b11_flush_after_failed_flight_posts_again() {
        let mut f = fake_rci(Reply::StatusError).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let mut st = saver.status();
        saver.request();
        within(f.posts.recv()).await.unwrap();
        status(&mut st, failed).await;
        *f.reply.lock().unwrap() = Reply::Ok;
        within(saver.flush()).await.unwrap();
        within(f.posts.recv()).await.unwrap();
        assert!(f.posts.try_recv().is_err(), "лишний POST");
        assert_eq!(*st.borrow(), SaveStatus::Idle);
        // Успешный полёт снял отметку: следующий flush флеш не трогает.
        within(saver.flush()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "POST после успешного сохранения");
    }

    // [мутация] `unsaved` от прошлого отказа при идущем полёте: flush ждёт этот полёт,
    // а не заказывает ещё один после его успеха.
    #[tokio::test(start_paused = true)]
    async fn rci_b11_flush_during_flight_after_failure_no_extra_post() {
        let mut f = fake_rci(Reply::StatusError).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        let mut st = saver.status();
        saver.request();
        within(f.posts.recv()).await.unwrap();
        status(&mut st, failed).await;
        *f.reply.lock().unwrap() = Reply::Ok;
        saver.request();
        within(f.posts.recv()).await.unwrap();
        within(saver.flush()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(f.posts.try_recv().is_err(), "лишний POST");
        assert_eq!(*st.borrow(), SaveStatus::Idle);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b11_flush_reports_failure() {
        let f = fake_rci(Reply::StatusError).await;
        let saver = spawn(f.rci.clone(), down_bus().await, up);
        saver.request();
        let e = within(saver.flush()).await.unwrap_err();
        assert!(e.to_string().contains("flash busy"), "{e}");
    }
}
