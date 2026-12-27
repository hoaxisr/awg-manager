//! Сохранение конфигурации NDMS во флеш (rci B9, B11; ADR-0012). Правки склеиваются в
//! одно сохранение; сохранение в полёте одно; конец полёта — событие `ConfigurationSaved`
//! шины ndm, а не ответ POST. Пока полёт открыт, снос записи ждёт (D-N3).

mod hold;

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
pub use hold::RemovalHold;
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
    /// Ответ — удержание взято; `idle` — и идущий полёт кончился.
    Hold { reply: oneshot::Sender<()>, idle: bool },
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
                    Some(Cmd::Hold { reply, idle }) => {
                        holds += 1;
                        if idle && flight.is_some() {
                            hold_waiters.push(reply);
                        } else {
                            let _ = reply.send(());
                        }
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
mod tests;
