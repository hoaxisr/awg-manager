//! Сеанс: одна задача владеет программой в терминале, её выводом и соединением окна (B5, B12, B13,
//! B16–B21, B26, B28, B29, B33). Соединения она не ждёт: вывод уходит в канал, размер которого держит
//! окно подтверждений, а ввод и подтверждения окно оставляет в `Flow`.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use awgm_proto::log;
use axum::body::Bytes;
use tokio::process::Child;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::Instant;

use crate::modes::Modes;
use crate::pty::{self, Exit, HUP_BOUND, Pty, Size};
use crate::ring::{RING, Ring};

mod live;

use live::{End, Session};

/// Сколько сеанс живёт без подключённого окна (B16).
pub const IDLE_BOUND: Duration = Duration::from_secs(15 * 60);
/// Предел ввода, который программа ещё не прочитала.
pub const INPUT_MAX: usize = 1 << 20;
/// Больше главная сторона за одно чтение не отдаёт.
const CHUNK: usize = 4096;
/// Повтор буфера — порциями не больше: окно успевает подтверждать по частям и на медленном канале (B27).
const PART: usize = 16 << 10;

pub type Open = Box<dyn Fn(Size) -> Result<(Pty, Child), Refuse> + Send>;

pub struct Cfg {
    pub open: Open,
    pub idle: Duration,
    pub hup: Duration,
}

impl Cfg {
    /// Программа — первый найденный из `paths` (B6). Ищется при каждом создании сеанса.
    pub fn login(paths: &[&Path]) -> Cfg {
        let paths: Vec<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();
        let path: Option<OsString> = std::env::var_os("PATH");
        let open = move |size| {
            let paths: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
            let login = pty::first_existing(&paths).ok_or(Refuse::NoLogin)?;
            pty::spawn(login, &[], size, path.as_deref()).map_err(|e| Refuse::Spawn(format!("{}: {e}", login.display())))
        };
        Cfg { open: Box::new(open), idle: IDLE_BOUND, hup: HUP_BOUND }
    }
}

/// Подключение окна (B24): `sid` и `have` — что у него уже на экране.
pub struct Attach {
    pub client: String,
    pub sid: Option<String>,
    pub have: Option<u64>,
    pub size: Size,
    pub takeover: bool,
}

/// Почему подключения нет.
#[derive(Debug, PartialEq, Eq)]
pub enum Refuse {
    NoLogin,
    Busy,
    Spawn(String),
    Stopping,
}

/// С чего окну начинать: байты в `Link::out` идут с номера `from`; `pre` в счёт не входит. До `to` —
/// повтор: вывод, который был в буфере к подключению.
#[derive(Debug, PartialEq, Eq)]
pub struct Hello {
    pub sid: String,
    pub from: u64,
    pub to: u64,
    pub reset: bool,
    pub pre: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    Bytes(Bytes),
    /// Последнее, что приходит.
    Exit(Exit),
}

/// Кто снял соединение. После `Out::Exit` не приходит: отправитель снят вместе с сеансом.
#[derive(Debug, PartialEq, Eq)]
pub enum Gone {
    TakenOver,
    Closed,
    Stopping,
}

/// Соединение окна с сеансом. Drop — обрыв: сеанс остаётся.
pub struct Link {
    pub hello: Hello,
    pub out: mpsc::UnboundedReceiver<Out>,
    pub gone: oneshot::Receiver<Gone>,
    conn: u64,
    flow: Arc<Flow>,
}

/// То, что окно оставляет владельцу сеанса.
#[derive(Default)]
struct Flow {
    state: Mutex<State>,
    changed: Notify,
}

#[derive(Default)]
struct State {
    /// Номер живого соединения; прежние ничего здесь не меняют.
    conn: Option<u64>,
    /// Номера байтов вывода: отправленного соединению и подтверждённого им (B26).
    sent: u64,
    acked: u64,
    /// Ввод — сеанса, а не соединения: принятое до обрыва дойдёт до программы.
    input: VecDeque<u8>,
    size: Option<Size>,
}

#[derive(Clone)]
pub struct Hub {
    tx: mpsc::UnboundedSender<Cmd>,
    /// Остановка началась. Мимо очереди: подключение, вставшее в неё раньше, программу уже не
    /// запустит, и срок трубки не идёт второй раз.
    stopping: Arc<AtomicBool>,
}

enum Cmd {
    Attach(Attach, oneshot::Sender<Result<Link, Refuse>>),
    /// `done` — команда исполнена, программа подобрана.
    Close { sid: String, client: String, done: oneshot::Sender<()> },
    Shutdown { done: oneshot::Sender<()> },
}

impl Hub {
    /// Сеанса ещё нет: его создаёт первое подключение (B5).
    pub fn spawn(cfg: Cfg) -> Hub {
        let (tx, rx) = mpsc::unbounded_channel();
        let stopping = Arc::<AtomicBool>::default();
        tokio::spawn(owner(cfg, rx, stopping.clone()));
        Hub { tx, stopping }
    }

    pub async fn attach(&self, a: Attach) -> Result<Link, Refuse> {
        let (reply, answer) = oneshot::channel();
        let _ = self.tx.send(Cmd::Attach(a, reply));
        // Ответа нет — владелец остановлен.
        answer.await.unwrap_or(Err(Refuse::Stopping))
    }

    /// Уход со страницы (B17). `sid` не тот или живо соединение другого `client` — ничего. Ждёт
    /// выхода программы.
    pub async fn close(&self, sid: &str, client: &str) {
        let (done, closed) = oneshot::channel();
        let _ = self.tx.send(Cmd::Close { sid: sid.to_owned(), client: client.to_owned(), done });
        let _ = closed.await;
    }

    /// Остановка модуля (B18): сеанс закрыт, новых подключений не будет. Ждёт выхода программы.
    pub async fn shutdown(&self) {
        self.stopping.store(true, Ordering::Relaxed);
        let (done, stopped) = oneshot::channel();
        let _ = self.tx.send(Cmd::Shutdown { done });
        let _ = stopped.await;
    }
}

impl Link {
    /// `false` — программа не читает, и очередь ввода полна: не принято ни байта.
    pub fn input(&self, b: Bytes) -> bool {
        self.flow.change(self.conn, |s| {
            let fits = s.input.len() + b.len() <= INPUT_MAX;
            if fits {
                s.input.extend(&b[..]);
            }
            fits
        })
    }

    /// Окно обработало вывод до байта `n`. `false` — столько не отправляли; меньше уже
    /// подтверждённого — не ошибка (B26).
    pub fn ack(&self, n: u64) -> bool {
        self.flow.change(self.conn, |s| {
            let sent = n <= s.sent;
            if sent {
                s.acked = s.acked.max(n);
            }
            sent
        })
    }

    pub fn resize(&self, size: Size) {
        self.flow.change(self.conn, |s| {
            s.size = Some(size);
            true
        });
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.flow.change(self.conn, |s| {
            s.conn = None;
            true
        });
    }
}

impl Flow {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Изменение от соединения `conn`; от прежнего — без действия.
    fn change(&self, conn: u64, f: impl FnOnce(&mut State) -> bool) -> bool {
        let mut s = self.lock();
        if s.conn != Some(conn) {
            return true;
        }
        let ok = f(&mut s);
        self.changed.notify_one();
        ok
    }
}

/// Владелец сеанса; команды — по одной. Дольше всего занят закрытием — до `Cfg::hup`: столько ждут и
/// остальные команды.
async fn owner(cfg: Cfg, mut rx: mpsc::UnboundedReceiver<Cmd>, stopping: Arc<AtomicBool>) {
    let mut session: Option<Session> = None;
    loop {
        let cmd = match &mut session {
            None => rx.recv().await,
            Some(s) => tokio::select! {
                cmd = rx.recv() => cmd,
                end = s.run() => {
                    let s = session.take().expect("сеанс был");
                    match end {
                        End::Exit(exit) => s.exited(exit),
                        End::Idle => s.hangup(None, "срок без клиента", cfg.hup).await,
                    }
                    continue;
                }
            },
        };
        match cmd {
            Some(Cmd::Attach(a, reply)) => {
                let link = if stopping.load(Ordering::Relaxed) { Err(Refuse::Stopping) } else { attach(&cfg, &mut session, a) };
                // Ответа уже не ждут — `Link` снимается здесь же, как обрыв.
                let _ = reply.send(link);
            }
            Some(Cmd::Close { sid, client, done }) => {
                if let Some(s) = session.take_if(|s| s.closable(&sid, &client)) {
                    s.hangup(Some(Gone::Closed), "закрыт со страницы", cfg.hup).await;
                }
                let _ = done.send(());
            }
            // `None` — `Hub` ни у кого нет: закрыть сеанс больше некому.
            stop => {
                if let Some(s) = session {
                    s.hangup(Some(Gone::Stopping), "остановка модуля", cfg.hup).await;
                }
                if let Some(Cmd::Shutdown { done }) = stop {
                    let _ = done.send(());
                }
                return;
            }
        }
    }
}

fn attach(cfg: &Cfg, session: &mut Option<Session>, a: Attach) -> Result<Link, Refuse> {
    let s = match session {
        Some(s) => s,
        None => {
            let s = Session::start(cfg, a.size).inspect_err(|r| match r {
                Refuse::NoLogin => log::warn("login не найден"),
                Refuse::Spawn(e) => log::error(format_args!("сеанс не создан: {e}")),
                Refuse::Busy | Refuse::Stopping => {}
            })?;
            log::info("сеанс создан");
            session.insert(s)
        }
    };
    s.attach(a)
}

pub async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
pub mod tests;
