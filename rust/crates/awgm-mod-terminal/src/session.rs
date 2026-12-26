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

struct Session {
    sid: String,
    pty: Pty,
    child: Child,
    size: Size,
    ring: Ring,
    modes: Modes,
    flow: Arc<Flow>,
    conn: Option<Conn>,
    /// Сколько соединений было; номер живого — последний.
    conns: u64,
    idle: Duration,
    /// Когда закрыть сеанс; есть, только пока нет соединения.
    idle_at: Option<Instant>,
}

/// Сторона владельца у соединения окна.
struct Conn {
    client: String,
    out: mpsc::UnboundedSender<Out>,
    gone: oneshot::Sender<Gone>,
}

/// Чем кончился сеанс, если его не закрыли командой.
enum End {
    Exit(Exit),
    Idle,
}

impl Session {
    fn start(cfg: &Cfg, size: Size) -> Result<Session, Refuse> {
        let sid = new_sid().map_err(|e| Refuse::Spawn(format!("/dev/urandom: {e}")))?;
        let (pty, child) = (cfg.open)(size)?;
        Ok(Session {
            sid,
            pty,
            child,
            size,
            ring: Ring::new(),
            modes: Modes::new(),
            flow: Arc::default(),
            conn: None,
            conns: 0,
            idle: cfg.idle,
            idle_at: None,
        })
    }

    /// Работает, пока программа не вышла и не кончился срок. Ожидание снимается без потерь: всё
    /// состояние — в `self`.
    async fn run(&mut self) -> End {
        loop {
            self.settle();
            let room = self.room();
            let typed = !self.flow.lock().input.is_empty();
            tokio::select! {
                status = self.child.wait() => return End::Exit(status.expect("потомка подбирает только модуль").into()),
                () = until(self.idle_at) => return End::Idle,
                () = self.flow.changed.notified() => {}
                () = self.pty.writable(), if typed => self.write(),
                () = self.pty.readable(), if room > 0 => {
                    self.read(room);
                }
            }
            // Готовность терминала tokio в бюджет задачи не засчитывает: без уступки при непрерывном
            // выводе не работали бы ни команды, ни остальные задачи рантайма.
            tokio::task::yield_now().await;
        }
    }

    /// Обрыв соединения и новый размер окна, оставленные в `flow`.
    fn settle(&mut self) {
        let size = {
            let mut s = self.flow.lock();
            if s.conn.is_none() && self.conn.take().is_some() {
                self.idle_at = Some(Instant::now() + self.idle);
            }
            s.size.take()
        };
        if let Some(size) = size {
            self.resize(size);
        }
    }

    /// Отказ терминала сеанс не трогает.
    fn resize(&mut self, size: Size) {
        let _ = self.pty.resize(size);
        self.size = size;
    }

    /// Сколько вывода можно прочитать: без окна — сколько угодно (B12), с ним неподтверждённое не
    /// больше буфера (B26).
    fn room(&self) -> usize {
        if self.conn.is_none() {
            return RING;
        }
        let s = self.flow.lock();
        RING - (s.sent - s.acked) as usize
    }

    /// Одно чтение, не больше `max` байт: в буфер и окну. 0 — сейчас читать нечего.
    fn read(&mut self, max: usize) -> usize {
        let mut buf = [0; CHUNK];
        let Ok(n) = self.pty.try_read(&mut buf[..max.min(CHUNK)]) else { return 0 };
        self.ring.push(&buf[..n]);
        self.modes.feed(&buf[..n]);
        if let Some(c) = &self.conn {
            // Сначала счёт: подтверждение может прийти сразу.
            self.flow.lock().sent = self.ring.end();
            let _ = c.out.send(Out::Bytes(Bytes::copy_from_slice(&buf[..n])));
        }
        n
    }

    fn write(&mut self) {
        let mut s = self.flow.lock();
        if let Ok(n) = self.pty.try_write(s.input.as_slices().0) {
            s.input.drain(..n);
        }
        if s.input.is_empty() {
            // Память большой вставки не остаётся до конца сеанса.
            s.input.shrink_to(CHUNK);
        }
    }

    fn attach(&mut self, a: Attach) -> Result<Link, Refuse> {
        self.settle();
        let foreign = self.conn.as_ref().is_some_and(|c| c.client != a.client);
        if foreign && !a.takeover {
            return Err(Refuse::Busy);
        }
        if let Some(old) = self.conn.take() {
            let _ = old.gone.send(Gone::TakenOver);
        }

        let have = a.have.filter(|&n| a.sid.as_ref() == Some(&self.sid) && self.ring.from(n).is_some());
        let reset = have.is_none();
        let from = have.unwrap_or_else(|| self.ring.fresh_start());
        let pre = if reset { self.modes.prelude() } else { String::new() };
        let (out, out_rx) = mpsc::unbounded_channel();
        let (gone, gone_rx) = oneshot::channel();
        let (head, tail) = self.ring.from(from).expect("байт в буфере");
        for part in head.chunks(PART).chain(tail.chunks(PART)) {
            let _ = out.send(Out::Bytes(Bytes::copy_from_slice(part)));
        }
        self.conns += 1;
        {
            let mut s = self.flow.lock();
            s.conn = Some(self.conns);
            s.sent = self.ring.end();
            s.acked = from;
        }
        self.conn = Some(Conn { client: a.client, out, gone });
        self.idle_at = None;
        if reset && a.size == self.size {
            // Размер прежний — SIGWINCH сам не придёт (B23). Отказ — как у `resize`.
            let _ = self.pty.winch();
        } else {
            self.resize(a.size);
        }
        log::info(if foreign { "перехват" } else { "подключение" });
        Ok(Link {
            hello: Hello { sid: self.sid.clone(), from, to: self.ring.end(), reset, pre },
            out: out_rx,
            gone: gone_rx,
            conn: self.conns,
            flow: self.flow.clone(),
        })
    }

    fn closable(&mut self, sid: &str, client: &str) -> bool {
        self.settle();
        self.sid == sid && self.conn.as_ref().is_none_or(|c| c.client == client)
    }

    /// Программа вышла (B13). Остаток вывода — мимо окна подтверждений, но с пределом: терминал
    /// может держать задача, которая пишет без конца.
    fn exited(mut self, exit: Exit) {
        let mut left = RING;
        while left > 0 {
            match self.read(left) {
                0 => break,
                n => left -= n,
            }
        }
        self.flow.lock().conn = None;
        if let Some(c) = self.conn {
            let _ = c.out.send(Out::Exit(exit));
        }
        ended(exit, "выход оболочки");
    }

    /// Повесить трубку (B14); `gone` — что сказать окну.
    async fn hangup(mut self, gone: Option<Gone>, why: &str, bound: Duration) {
        self.flow.lock().conn = None;
        if let (Some(c), Some(gone)) = (self.conn.take(), gone) {
            let _ = c.gone.send(gone);
        }
        ended(pty::hangup(self.pty, &mut self.child, bound).await, why);
    }
}

fn ended(exit: Exit, why: &str) {
    let (what, n) = match exit {
        Exit::Code(n) => ("код", n),
        Exit::Signal(n) => ("сигнал", n),
    };
    log::info(format_args!("сеанс завершён: {what} {n}, причина: {why}"));
}

pub async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// 16 случайных байт, 32 знака hex.
fn new_sid() -> io::Result<String> {
    let mut b = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(b)))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::net::UnixStream as StdStream;

    use awgm_devkit::TmpDir;
    use awgm_devkit::rig::{LIMIT, within};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixStream;
    use tokio::time::sleep;

    use crate::pty::tests::{STAY, from_child, idle, line, to_child};

    const SEC: Duration = Duration::from_secs(1);

    fn kill(pid: i32, sig: i32) -> bool {
        // SAFETY: kill(2) без указателей.
        unsafe { libc::kill(pid, sig) == 0 }
    }

    /// Процесса нет: вышел и подобран.
    pub fn dead(pid: i32) -> bool {
        !kill(pid, 0)
    }

    /// Программы, запущенные `open`; в конце теста, и при провале, их группы убиты.
    #[derive(Clone, Default)]
    pub struct Pids(Arc<Mutex<Vec<i32>>>);

    impl Pids {
        fn add(&self, c: &Child) {
            self.0.lock().unwrap().push(c.id().unwrap() as i32);
        }

        pub fn all(&self) -> Vec<i32> {
            self.0.lock().unwrap().clone()
        }

        /// Программа была одна.
        pub fn only(&self) -> i32 {
            let [pid] = self.all()[..] else { panic!("{:?}", self.all()) };
            pid
        }
    }

    pub struct Killed(pub Pids);

    impl Drop for Killed {
        fn drop(&mut self) {
            for pid in self.0.all() {
                kill(-pid, libc::SIGKILL);
            }
        }
    }

    /// Задача со своим терминалом; в конце теста убита.
    struct Job(i32);

    impl Drop for Job {
        fn drop(&mut self) {
            kill(self.0, libc::SIGKILL);
        }
    }

    pub fn sh_cfg(script: &str) -> (Cfg, Pids) {
        let (script, pids) = (script.to_owned(), Pids::default());
        let seen = pids.clone();
        let open = move |size| {
            let (pty, child) = pty::spawn(Path::new("/bin/sh"), &["-c", &script], size, std::env::var_os("PATH").as_deref()).unwrap();
            seen.add(&child);
            Ok((pty, child))
        };
        // Срок трубки — запасной: оболочка выходит по SIGHUP.
        (Cfg { open: Box::new(open), idle: IDLE_BOUND, hup: LIMIT / 2 }, pids)
    }

    pub fn sh(script: &str) -> (Hub, Pids, Killed) {
        let (cfg, pids) = sh_cfg(script);
        (Hub::spawn(cfg), pids.clone(), Killed(pids))
    }

    /// Вместо терминала — `socketpair`, вторая сторона уходит в канал; программа — праздный `sleep`,
    /// SIGHUP ему не приходит. Весь ввод-вывод внутри рантайма, поэтому годятся подменные часы.
    pub fn pair_cfg() -> (Cfg, mpsc::UnboundedReceiver<StdStream>, Pids) {
        let pids = Pids::default();
        let seen = pids.clone();
        let (tx, far) = mpsc::unbounded_channel();
        let open = move |_| {
            let (ours, theirs) = StdStream::pair().unwrap();
            theirs.set_nonblocking(true).unwrap();
            let child = tokio::process::Command::new("sleep").arg("1000").process_group(0).spawn().unwrap();
            seen.add(&child);
            tx.send(theirs).unwrap();
            Ok((Pty::from_fd(ours.into()).unwrap(), child))
        };
        (Cfg { open: Box::new(open), idle: IDLE_BOUND, hup: HUP_BOUND }, far, pids)
    }

    pub struct Pair {
        pub hub: Hub,
        far: mpsc::UnboundedReceiver<StdStream>,
        pub pids: Pids,
        _killed: Killed,
    }

    impl Pair {
        pub fn new() -> Pair {
            let (cfg, far, pids) = pair_cfg();
            Pair { hub: Hub::spawn(cfg), far, pids: pids.clone(), _killed: Killed(pids) }
        }

        pub fn far(&mut self) -> UnixStream {
            UnixStream::from_std(self.far.try_recv().unwrap()).unwrap()
        }
    }

    /// Владелец сеанса — в своём рантайме на отдельном потоке: застрявший, он не остановит тест.
    struct Apart {
        hub: Hub,
        rt: tokio::runtime::Handle,
        _stop: oneshot::Sender<()>,
    }

    impl Apart {
        fn new(cfg: Cfg) -> Apart {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                rt.block_on(async {
                    let (stop, stopped) = oneshot::channel();
                    tx.send(Apart { hub: Hub::spawn(cfg), rt: tokio::runtime::Handle::current(), _stop: stop }).ok().unwrap();
                    let _ = stopped.await;
                });
            });
            rx.recv().unwrap()
        }
    }

    fn by(client: &str) -> Attach {
        Attach { client: client.to_owned(), sid: None, have: None, size: Size::DEFAULT, takeover: false }
    }

    fn take(client: &str) -> Attach {
        Attach { takeover: true, ..by(client) }
    }

    fn resume(client: &str, sid: &str, have: u64) -> Attach {
        Attach { sid: Some(sid.to_owned()), have: Some(have), ..by(client) }
    }

    /// Окно: копит вывод и подтверждает его.
    struct Win {
        link: Link,
        got: Vec<u8>,
    }

    impl Win {
        async fn new(hub: &Hub, a: Attach) -> Win {
            Win { link: within("подключение", hub.attach(a)).await.ok().unwrap(), got: Vec::new() }
        }

        fn sid(&self) -> String {
            self.link.hello.sid.clone()
        }

        fn end(&self) -> u64 {
            self.link.hello.from + self.got.len() as u64
        }

        /// Очередная порция принята; `Some` — программа вышла.
        async fn next(&mut self) -> Option<Exit> {
            let seen = String::from_utf8_lossy(&self.got[self.got.len().saturating_sub(100)..]).into_owned();
            match within(&format!("вывод после {seen:?}"), self.link.out.recv()).await.expect("сеанс снят") {
                Out::Bytes(b) => self.got.extend_from_slice(&b),
                Out::Exit(e) => return Some(e),
            }
            assert!(self.link.ack(self.end()));
            None
        }

        async fn until(&mut self, what: &str) {
            while !self.got.windows(what.len()).any(|w| w == what.as_bytes()) {
                assert_eq!(self.next().await, None, "{what:?}");
            }
        }

        /// Принимает вывод до байта `at` — и не больше.
        async fn upto(&mut self, at: u64) {
            while self.end() < at {
                assert_eq!(self.next().await, None);
            }
            assert_eq!(self.end(), at);
        }

        async fn exit(&mut self) -> Exit {
            loop {
                if let Some(e) = self.next().await {
                    return e;
                }
            }
        }

        fn say(&self, text: &str) {
            assert!(self.link.input(Bytes::copy_from_slice(text.as_bytes())));
        }
    }

    /// Всё, что пришло соединению на сейчас.
    fn arrived(link: &mut Link) -> Vec<u8> {
        let mut got = Vec::new();
        while let Ok(o) = link.out.try_recv() {
            let Out::Bytes(b) = o else { panic!("{o:?}") };
            got.extend_from_slice(&b);
        }
        got
    }

    /// Вывод `seq 1 n`.
    fn seq(n: u32) -> String {
        (1..=n).map(|i| format!("{i}\n")).collect()
    }

    /// Байты с номерами `0..n`: по значению виден сдвиг.
    pub fn bytes(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    /// Оболочка исполняет, что ей напишут; терминал ничего не добавляет.
    pub const EVAL: &str = "stty raw -echo; echo R; while read -r x; do eval \"$x\"; done";

    // Мутации: `open` в `Hub::spawn`; `sid` постоянный → красный (второе — в
    // `session_exit_follows_leader_not_eof`).
    #[tokio::test]
    async fn session_created_by_attach_b5() {
        let (hub, pids, _k) = sh(EVAL);
        // Ответ пришёл — владелец уже работал.
        hub.close("нет", "A").await;
        assert_eq!(pids.all(), [0i32; 0]);
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R").await;
        let sid = a.sid();
        assert!(sid.len() == 32 && sid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{sid}");
        let again = Win::new(&hub, by("A")).await;
        assert_eq!(again.sid(), sid);
        assert!(!dead(pids.only()));
    }

    // B7. Мутации: без записи в журнал; `NoLogin` как `Spawn` → красный.
    #[tokio::test]
    async fn session_no_login_refused_b7() {
        let d = TmpDir::new("nologin");
        let at = pty::LOGIN.map(|p| d.join(&p[1..]));
        let hub = Hub::spawn(Cfg::login(&[&at[0], &at[1], &at[2]]));
        log::take_lines();
        for _ in 0..2 {
            assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::NoLogin));
        }
        assert_eq!(log::take_lines(), ["W login не найден"; 2]);
    }

    // B6, B8: программа — первая найденная, `PATH` — модуля. Мутации: `PATH` не передан; брать
    // первый путь без проверки → красный.
    #[tokio::test]
    async fn session_login_is_first_existing_b6() {
        let cfg = Cfg::login(&[Path::new("/нет/login"), Path::new("/usr/bin/env")]);
        assert_eq!((cfg.idle, cfg.hup), (IDLE_BOUND, HUP_BOUND));
        let hub = Hub::spawn(cfg);
        let mut a = Win::new(&hub, by("A")).await;
        assert_eq!(a.exit().await, Exit::Code(0));
        let out = String::from_utf8(a.got).unwrap();
        assert!(out.lines().any(|l| l == format!("PATH={}", std::env::var("PATH").unwrap())), "{out}");
    }

    // Мутация: текст отказа не в журнале → красный.
    #[tokio::test]
    async fn session_spawn_failure_is_logged() {
        let hub = Hub::spawn(Cfg { open: Box::new(|_| Err(Refuse::Spawn("нет памяти".into()))), idle: SEC, hup: SEC });
        log::take_lines();
        assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::Spawn("нет памяти".into())));
        assert_eq!(log::take_lines(), ["E сеанс не создан: нет памяти"]);
    }

    // Ввод принят до обрыва — программа его получит. Мутации: читать только при соединении; новому
    // окну отдавать `start()` → красный.
    #[tokio::test]
    async fn session_reads_without_client_b12() {
        let d = TmpDir::new("alone");
        let f = d.join("f");
        let mut said = from_child(&f);
        let (hub, _p, _k) = sh(EVAL);
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R\n").await;
        a.say(&format!("seq 1 70000; echo D >{}\n", f.display()));
        drop(a);
        assert_eq!(line(&mut said).await, "D");

        let want = format!("R\n{}", seq(70000)).into_bytes();
        assert!(want.len() > 400_000);
        let mut b = Win::new(&hub, by("B")).await;
        assert!(b.link.hello.reset);
        b.upto(want.len() as u64).await;
        let from = b.link.hello.from as usize;
        // Начало — с целой строки, и отдано всё, что было в буфере.
        assert!(from > 0 && want[from - 1] == b'\n' && want.len() - from >= RING - 4096, "{from}");
        assert!(b.got == want[from..]);
    }

    // Мутация: `from = have + 1` → красный.
    #[tokio::test]
    async fn session_resumes_exactly_from_have_b20() {
        let (hub, _p, _k) = sh(EVAL);
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R\n").await;
        a.say("seq 1 20000\n");
        let want = format!("R\n{}", seq(20000)).into_bytes();
        while a.end() < 50_000 {
            a.next().await;
        }
        // Прежнее соединение ещё живо; последнее из отправленного ему окно не приняло.
        let k = a.end() - 1000;
        a.got.truncate(k as usize);
        let mut b = Win::new(&hub, resume("A", &a.sid(), k)).await;
        let to = b.link.hello.to;
        assert_eq!(b.link.hello, Hello { sid: a.sid(), from: k, to, reset: false, pre: String::new() });
        b.upto(want.len() as u64).await;
        assert!([a.got, b.got].concat() == want);
        // Принято всё, что было: продолжать не с чего, но и начинать заново незачем.
        let c = Win::new(&hub, resume("A", &b.link.hello.sid, want.len() as u64)).await;
        assert_eq!((c.link.hello.from, c.link.hello.reset), (want.len() as u64, false));
    }

    // Мутации: не сравнивать `sid`; вытесненный байт — `from = start()` без `reset` → красный.
    #[tokio::test]
    async fn session_fresh_when_have_evicted_b21() {
        let (hub, _p, _k) = sh(EVAL);
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R\n").await;
        a.say("seq 1 70000\n");
        let end = 2 + seq(70000).len() as u64;
        a.upto(end).await;
        let sid = a.sid();
        for (sid, have) in [(&*sid, 10), (&*sid, end + 1), ("чужой", end - 10)] {
            let mut b = Win::new(&hub, resume("A", sid, have)).await;
            let h = &b.link.hello;
            assert!(h.reset && h.pre == "\x1b[0m" && h.from >= end - RING as u64, "{h:?}");
            assert_eq!(h.sid, a.sid());
            b.upto(end).await;
            assert!(b.got[..] == a.got[b.link.hello.from as usize..]);
        }
    }

    // Повтор кончается там, где кончался буфер: ни подтверждённое, ни вывод после подключения границу не
    // двигают. Мутации: `to` — `from`; `to` — длина буфера → красный.
    #[tokio::test(start_paused = true)]
    async fn session_hello_names_replay_end() {
        let mut p = Pair::new();
        let first = p.hub.attach(by("A")).await.ok().unwrap();
        assert_eq!((first.hello.from, first.hello.to), (0, 0));
        drop(first);
        let mut far = p.far();
        let mut end = 0;
        for size in [100, RING] {
            far.write_all(&vec![b'x'; size]).await.unwrap();
            sleep(SEC).await;
            end += size as u64;
            let sid = p.hub.attach(by("A")).await.ok().unwrap().hello.sid.clone();
            for a in [by("A"), resume("A", &sid, end - 10), resume("A", &sid, end)] {
                let mut link = p.hub.attach(a).await.ok().unwrap();
                assert_eq!(link.hello.to, end);
                assert_eq!(arrived(&mut link).len() as u64, end - link.hello.from);
                assert!(link.ack(end));
                far.write_all(b"after").await.unwrap();
                sleep(SEC).await;
                assert_eq!(arrived(&mut link), b"after");
                end += 5;
            }
        }
    }

    // Мутация: `pre` — первым `Out::Bytes` → красный.
    #[tokio::test]
    async fn fresh_prelude_not_counted() {
        let (hub, _p, _k) = sh("stty raw -echo; printf 'R\\033[?1049hвид'; read x");
        let mut a = Win::new(&hub, by("A")).await;
        a.until("вид").await;
        assert_eq!((a.link.hello.pre.as_str(), a.link.hello.from), ("\x1b[0m", 0));
        let mut b = Win::new(&hub, by("A")).await;
        assert_eq!((b.link.hello.pre.as_str(), b.link.hello.from), ("\x1b[0m\x1b[?1049h", 0));
        b.upto(a.end()).await;
        assert_eq!(b.got, a.got);
    }

    // Новому окну — SIGWINCH и при прежнем размере; прежний — тот, что стоит сейчас, а не при
    // запуске. Сигналы получают разные программы: пришедший посреди обработки оболочка теряет.
    // Мутации: без `winch`; `Link::resize` пустой; размер после него не запомнен → красный.
    #[tokio::test]
    async fn session_fresh_attach_redraws_b23() {
        let size = Size::new(90, 20).unwrap();
        let one = |n: u8| format!("sh -c 'trap \"echo W{n}; exit\" WINCH; echo R{n}; {STAY}'");
        let (hub, _p, _k) = sh(&format!("{}; {}", one(1), one(2)));
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R1").await;
        a.link.resize(size);
        a.until("W1\r\nR2").await;
        let mut b = Win::new(&hub, Attach { size, ..take("B") }).await;
        b.until("W2").await;
    }

    // Размер окна стоит к ответу на подключение. Мутации: не ставить; ставить только при `reset` →
    // красный.
    #[tokio::test]
    async fn session_attach_sets_size_b11() {
        let size = |c, r| Size::new(c, r).unwrap();
        let (hub, _p, _k) = sh(EVAL);
        let mut a = Win::new(&hub, Attach { size: size(70, 10), ..by("A") }).await;
        a.until("R").await;
        a.say("stty size\n");
        a.until("10 70\n").await;
        let mut b = Win::new(&hub, Attach { size: size(100, 30), ..take("B") }).await;
        b.say("stty size\n");
        b.until("30 100\n").await;
        let mut c = Win::new(&hub, Attach { size: size(120, 40), ..resume("B", &b.sid(), b.end()) }).await;
        assert!(!c.link.hello.reset);
        c.say("stty size\n");
        c.until("40 120\n").await;
    }

    // Рантайм простаивает, если подменные часы дошли: всё, что могло прийти, пришло. Мутации: окно не
    // проверяется; порция без вычета неподтверждённого (окно открыто на 1000) → красный.
    #[tokio::test(start_paused = true)]
    async fn session_window_is_exactly_ring_b26() {
        let mut p = Pair::new();
        let mut link = p.hub.attach(by("A")).await.ok().unwrap();
        let mut far = p.far();
        let writer = tokio::spawn(async move {
            far.write_all(&bytes(1 << 20)).await.unwrap();
            far
        });
        let mut got = Vec::new();
        for (ack, want) in [(0, RING), (RING, 2 * RING), (RING + 1000, 2 * RING + 1000), (2 * RING, 3 * RING)] {
            assert!(link.ack(ack as u64));
            for _ in 0..2 {
                sleep(SEC).await;
                got.extend(arrived(&mut link));
                assert_eq!(got.len(), want);
            }
            assert!(!writer.is_finished());
        }
        assert!(link.ack(3 * RING as u64));
        sleep(SEC).await;
        got.extend(arrived(&mut link));
        assert!(got == bytes(1 << 20));
        assert!(writer.is_finished());
    }

    // Мутация: обрыв соединения не замечен → красный.
    #[tokio::test(start_paused = true)]
    async fn session_link_drop_resumes_reading_b26() {
        let mut p = Pair::new();
        let link = p.hub.attach(by("A")).await.ok().unwrap();
        let mut far = p.far();
        let writer = tokio::spawn(async move { far.write_all(&bytes(1 << 20)).await.map(|()| far) });
        sleep(SEC).await;
        assert!(!writer.is_finished());
        drop(link);
        sleep(SEC).await;
        assert!(writer.is_finished());
    }

    // Программа не читает ввод, пока не выведет своё. Мутация: запись до конца (`writable().await` в
    // цикле) → красный. Байт ввода потерян или повторён → красный.
    #[tokio::test]
    async fn session_input_does_not_block_output() {
        let d = TmpDir::new("both");
        let (f, g) = (d.join("f"), d.join("g"));
        let mut said = from_child(&f);
        let (hub, _p, _k) = sh(&format!(
            "stty raw -echo; echo R; dd if=/dev/zero bs=1k count=300 2>/dev/null; echo D >{0}; head -c 65536 >{1}; echo E >{0}; read x",
            f.display(),
            g.display()
        ));
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R\n").await;
        let typed = bytes(65536);
        assert!(a.link.input(Bytes::from(typed.clone())));
        for want in ["D", "E"] {
            let got = tokio::select! {
                l = line(&mut said) => l,
                () = async { while a.next().await.is_none() {} } => panic!("программа вышла"),
            };
            assert_eq!(got, want);
        }
        assert!(std::fs::read(&g).unwrap() == typed);
    }

    // Мутации: без предела; `queued + b > INPUT_MAX` → `>=`; отвергнутое принято частью → красный.
    #[tokio::test]
    async fn session_input_queue_capped_p3() {
        let d = TmpDir::new("cap");
        let f = d.join("f");
        let mut say = to_child(&f);
        let (hub, _p, _k) =
            sh(&format!("stty raw -echo; echo R; read x <{}; echo A; head -c {INPUT_MAX} | wc -c; read x; echo \"<$x>\"; read x", f.display()));
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R").await;
        let part = Bytes::from(vec![b'.'; INPUT_MAX / 4]);
        let took: Vec<bool> = (0..5).map(|_| a.link.input(part.clone())).collect();
        assert_eq!(took, [true, true, true, true, false]);
        say.write_all(b"\n").await.unwrap();
        a.until(&format!("A\n{INPUT_MAX}\n")).await;
        a.say("ещё\n");
        a.until("<ещё>").await;
    }

    // Мутации: прежнему — ничего; тот же `client` — `Busy` → красный.
    #[tokio::test]
    async fn session_same_client_takes_over_p5() {
        let (hub, pids, _k) = sh(EVAL);
        let mut a = Win::new(&hub, by("A")).await;
        let mut b = Win::new(&hub, by("A")).await;
        assert_eq!(within("gone", &mut a.link.gone).await, Ok(Gone::TakenOver));
        b.until("R").await;
        b.say("echo $$\n");
        b.until(&format!("{}\n", pids.only())).await;
    }

    // Мутации: `hangup` при перехвате; `takeover` не спрашивать → красный.
    #[tokio::test]
    async fn session_other_client_busy_then_takeover_b29() {
        let (hub, pids, _k) = sh(EVAL);
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R").await;
        assert_eq!(hub.attach(by("B")).await.err(), Some(Refuse::Busy));
        a.say("echo цел\n");
        a.until("цел").await;
        let mut b = Win::new(&hub, take("B")).await;
        assert_eq!(b.sid(), a.sid());
        assert_eq!(within("gone", &mut a.link.gone).await, Ok(Gone::TakenOver));
        b.say("echo $$\n");
        b.until(&format!("{}\n", pids.only())).await;
    }

    // Обрыв и подключение подряд, владелец между ними не работал; повторы — `select` выбирает
    // случайно. Мутация: при подключении обрыв не замечать → `Busy`, красный.
    #[tokio::test]
    async fn session_dropped_link_is_not_busy() {
        let (hub, _p, _k) = sh(EVAL);
        for i in 0..50 {
            let link = hub.attach(by(&i.to_string())).await;
            assert!(link.is_ok(), "{i} {:?}", link.err());
        }
    }

    // Мутации: `acked` без `max`; `ack` больше отправленного принят; соединение без сверки номера
    // (подтверждение, ввод, обрыв) → красный.
    #[tokio::test(start_paused = true)]
    async fn session_stale_ack_is_noop() {
        let mut p = Pair::new();
        let mut a = p.hub.attach(by("A")).await.ok().unwrap();
        let mut far = p.far();
        let (mut far_rx, mut far_tx) = far.split();
        let data = bytes(1 << 20);
        let mut write = std::pin::pin!(far_tx.write_all(&data));
        assert!(idle(async { write.as_mut().await.unwrap() }).await);
        macro_rules! pump {
            () => {
                tokio::select! {
                    _ = &mut write => panic!("записано всё"),
                    () = sleep(SEC) => {}
                }
            };
        }
        pump!();
        assert_eq!(arrived(&mut a).len(), RING);
        assert!(a.ack(1000));
        pump!();
        assert_eq!(arrived(&mut a).len(), 1000);
        let sent = RING as u64 + 1000;
        for (n, ok) in [(500, true), (0, true), (1000, true), (sent + 1, false)] {
            assert_eq!(a.ack(n), ok, "{n}");
            pump!();
            assert_eq!(arrived(&mut a).len(), 0, "{n}");
        }
        // Меньшее не вернуло окно назад: от 1000 до 1500 — ровно 500.
        assert!(a.ack(1500));
        pump!();
        assert_eq!(arrived(&mut a).len(), 500);

        let sent = sent + 500;
        let mut b = p.hub.attach(resume("A", &a.hello.sid, 5000)).await.ok().unwrap();
        assert_eq!((b.hello.from, b.hello.reset), (5000, false));
        pump!();
        assert_eq!(arrived(&mut b).len(), RING);
        assert!(a.ack(sent) && a.ack(u64::MAX) && a.input(Bytes::from_static(b"stale")));
        drop(a);
        pump!();
        assert_eq!(arrived(&mut b).len(), 0);
        // Ответ на `ack` больше отправленного — по счёту нового соединения.
        assert!(!b.ack(5000 + RING as u64 + 1));
        assert!(b.input(Bytes::from_static(b"new")));
        pump!();
        let mut typed = [0; 16];
        let n = far_rx.read(&mut typed).await.unwrap();
        assert_eq!(&typed[..n], b"new");
    }

    // Мутация: `close` без сверки `sid` → красный.
    #[tokio::test]
    async fn session_close_wrong_sid_is_noop() {
        let (hub, pids, _k) = sh(EVAL);
        let mut a = Win::new(&hub, by("A")).await;
        within("close", hub.close(&"0".repeat(32), "A")).await;
        a.until("R").await;
        a.say("echo цел\n");
        a.until("цел").await;
        assert!(!dead(pids.only()));
    }

    // Мутация: `close` без сравнения `client` → красный.
    #[tokio::test]
    async fn session_close_from_replaced_client_is_noop() {
        let (hub, pids, _k) = sh(EVAL);
        let a = Win::new(&hub, by("A")).await;
        let mut b = Win::new(&hub, take("B")).await;
        let sid = b.sid();
        within("close", hub.close(&sid, "A")).await;
        b.until("R").await;
        b.say("echo цел\n");
        b.until("цел").await;
        drop(a);
        within("close", hub.close(&sid, "B")).await;
        assert!(dead(pids.only()));
        assert_eq!(within("gone", &mut b.link.gone).await, Ok(Gone::Closed));
    }

    // Мутация: без соединения не закрывать → красный.
    #[tokio::test]
    async fn session_close_without_link_closes() {
        let (hub, pids, _k) = sh(EVAL);
        let sid = Win::new(&hub, by("B")).await.sid();
        within("close", hub.close(&sid, "A")).await;
        assert!(dead(pids.only()));
        assert_ne!(Win::new(&hub, by("A")).await.sid(), sid);
    }

    // Терминал держит фоновая задача, а сеанс кончился. Мутация: конец — по чтению, а не по выходу
    // лидера → красный.
    #[tokio::test]
    async fn session_exit_follows_leader_not_eof() {
        let d = TmpDir::new("leader");
        let f = d.join("f");
        let mut said = from_child(&f);
        let (hub, pids, _k) = sh(EVAL);
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R").await;
        a.say(&format!("set -m; sleep 1000 & echo $! >{}; echo last; exit 3\n", f.display()));
        let job = Job(line(&mut said).await.parse().unwrap());
        assert_eq!(a.exit().await, Exit::Code(3));
        assert_eq!(a.got, b"R\nlast\n");
        // Дальше — ничего: ни вывода, ни причины.
        assert_eq!(within("конец вывода", a.link.out.recv()).await, None);
        assert!(within("gone", &mut a.link.gone).await.is_err());
        assert!(!dead(job.0) && dead(pids.only()));
        // Соединение кончившегося сеанса ничего не принимает и ни на что не отвечает отказом.
        assert!(a.link.ack(u64::MAX) && a.link.input(Bytes::from(vec![0; INPUT_MAX + 1])));

        let mut b = Win::new(&hub, resume("A", &a.sid(), a.end())).await;
        assert_ne!(b.sid(), a.sid());
        assert_eq!((b.link.hello.from, b.link.hello.reset), (0, true));
        b.until("R").await;
        b.say("kill -9 $$\n");
        assert_eq!(b.exit().await, Exit::Signal(libc::SIGKILL));
        assert_eq!(b.got, b"R\n");
    }

    // Окно закрыто, а хвост и `exit` доходят. Мутации: не дочитывать; дочитывать в пределах окна →
    // красный.
    #[tokio::test]
    async fn session_exit_drains_past_window() {
        let (hub, _p, _k) = sh(EVAL);
        let mut link = hub.attach(by("A")).await.ok().unwrap();
        assert_eq!(within("R", link.out.recv()).await, Some(Out::Bytes(Bytes::from_static(b"R\n"))));
        let (mut got, size) = (2, RING + 3000);
        assert!(link.input(Bytes::from(format!("head -c {} /dev/zero; exit 4\n", size - got))));
        let exit = loop {
            match within("вывод", link.out.recv()).await.unwrap() {
                Out::Bytes(b) => got += b.len(),
                Out::Exit(e) => break e,
            }
        };
        assert_eq!((got, exit), (size, Exit::Code(4)));
    }

    /// Вместо терминала — `/dev/random`: читать есть что всегда. С терминалом и `yes` чтение, бывает,
    /// обгоняет запись, и сломанный код проходит.
    fn endless() -> (Apart, Pids, Killed) {
        let pids = Pids::default();
        let seen = pids.clone();
        let open = move |_| {
            let child = tokio::process::Command::new("sleep").arg("1000").process_group(0).spawn().unwrap();
            seen.add(&child);
            Ok((Pty::from_fd(File::open("/dev/random").unwrap().into()).unwrap(), child))
        };
        (Apart::new(Cfg { open: Box::new(open), idle: IDLE_BOUND, hup: HUP_BOUND }), pids.clone(), Killed(pids))
    }

    // Программа вышла, а терминал пишет без конца: задача в своей группе. Мутация: дочитывать без
    // предела → красный.
    #[tokio::test]
    async fn session_exit_drain_is_bounded() {
        let (apart, pids, _k) = endless();
        let mut link = within("подключение", apart.hub.attach(by("A"))).await.ok().unwrap();
        let mut got = 0;
        while got < RING {
            let Some(Out::Bytes(b)) = within("окно", link.out.recv()).await else { panic!() };
            got += b.len();
        }
        assert_eq!(got, RING);
        // Окно закрыто: всё, что придёт дальше, — после выхода.
        assert!(kill(pids.only(), libc::SIGKILL));
        let mut tail = 0;
        let exit = loop {
            match within("exit", link.out.recv()).await.unwrap() {
                Out::Bytes(b) => tail += b.len(),
                Out::Exit(e) => break e,
            }
            assert!(tail <= RING, "{tail}");
        };
        assert_eq!((tail, exit), (RING, Exit::Signal(libc::SIGKILL)));
    }

    // Вывод непрерывен, клиента нет — рантайм и команды живы. Мутация: без уступки после порции →
    // красный.
    #[tokio::test]
    async fn session_endless_output_yields() {
        let (apart, pids, _k) = endless();
        drop(within("подключение", apart.hub.attach(by("A"))).await);
        for _ in 0..10 {
            let other = apart.rt.spawn(async {
                for _ in 0..100 {
                    tokio::task::yield_now().await;
                }
            });
            within("другая задача", other).await.unwrap();
            let mut b = Win::new(&apart.hub, by("B")).await;
            b.next().await;
        }
        let sid = Win::new(&apart.hub, by("B")).await.sid();
        within("close", apart.hub.close(&sid, "B")).await;
        assert!(dead(pids.only()));
    }

    // Мутации: срок не взводится; взводится при подключении, а не при уходе → красный.
    #[tokio::test(start_paused = true)]
    async fn session_idle_bound_q2() {
        let mut p = Pair::new();
        let link = p.hub.attach(by("A")).await.ok().unwrap();
        let _far = p.far();
        let (sid, pid) = (link.hello.sid.clone(), p.pids.only());
        // Подключённое окно срока не имеет.
        sleep(2 * IDLE_BOUND).await;
        log::take_lines();
        drop(link);
        sleep(IDLE_BOUND - SEC).await;
        assert!(!dead(pid));
        assert_eq!(log::take_lines(), [""; 0]);
        sleep(2 * SEC).await;
        // Владелец отвечает, когда закрытие кончилось.
        p.hub.close(&sid, "A").await;
        assert!(dead(pid));
        assert_eq!(log::take_lines(), ["I сеанс завершён: сигнал 9, причина: срок без клиента"]);
    }

    // Мутации: подключение срока не снимает; второй уход его не взводит → красный.
    #[tokio::test(start_paused = true)]
    async fn session_attach_disarms_idle_q2() {
        let mut p = Pair::new();
        drop(p.hub.attach(by("A")).await);
        let _far = p.far();
        let pid = p.pids.only();
        for _ in 0..2 {
            sleep(IDLE_BOUND - SEC).await;
            let link = p.hub.attach(by("A")).await.ok().unwrap();
            sleep(2 * IDLE_BOUND).await;
            assert!(!dead(pid));
            drop(link);
        }
        sleep(IDLE_BOUND + SEC).await;
        p.hub.close("", "A").await;
        assert!(dead(p.pids.only()));
    }

    // Мутации: без `hangup`; прежнему — `Closed`; после остановки сеанс создаётся → красный.
    #[tokio::test]
    async fn session_shutdown_hangs_up_b18() {
        let d = TmpDir::new("stop");
        let f = d.join("f");
        let mut said = from_child(&f);
        let (hub, pids, _k) = sh(&format!("trap 'echo hup >{}; exit 5' HUP; echo R; {STAY}", f.display()));
        let mut a = Win::new(&hub, by("A")).await;
        a.until("R").await;
        log::take_lines();
        within("shutdown", hub.shutdown()).await;
        assert!(dead(pids.only()));
        assert_eq!(line(&mut said).await, "hup");
        assert_eq!(within("gone", &mut a.link.gone).await, Ok(Gone::Stopping));
        assert_eq!(log::take_lines(), ["I сеанс завершён: код 5, причина: остановка модуля"]);
        assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::Stopping));
        within("close", hub.close(&a.sid(), "A")).await;
        within("shutdown", hub.shutdown()).await;

        // Без сеанса — так же.
        let (hub, pids, _k) = sh(EVAL);
        within("shutdown", hub.shutdown()).await;
        assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::Stopping));
        assert_eq!(pids.all(), [0i32; 0]);
    }

    // Программа не выходит по SIGHUP; в очереди за закрытием — подключение, за ним остановка. Второй
    // программы нет: иначе срок трубки шёл бы дважды. Мутация: `attach` признак не смотрит → красный.
    #[tokio::test(start_paused = true)]
    async fn session_stopping_refuses_queued_attach() {
        let mut p = Pair::new();
        let link = p.hub.attach(by("A")).await.ok().unwrap();
        let _far = p.far();
        let sid = link.hello.sid.clone();
        let (t, hub) = (Instant::now(), &p.hub);
        // `join!` опрашивает по порядку, и команды встают в очередь так же.
        let (_, link, ()) = tokio::join!(hub.close(&sid, "A"), hub.attach(by("A")), hub.shutdown());
        assert_eq!(link.err(), Some(Refuse::Stopping));
        assert!(dead(p.pids.only()));
        assert!(t.elapsed() < HUP_BOUND + SEC, "{:?}", t.elapsed());
    }

    // Большая вставка памяти за собой не оставляет. Мутация: без `shrink_to` → красный.
    #[tokio::test(start_paused = true)]
    async fn session_input_memory_returned() {
        let mut p = Pair::new();
        let link = p.hub.attach(by("A")).await.ok().unwrap();
        let mut far = p.far();
        let typed = bytes(INPUT_MAX);
        assert!(link.input(Bytes::from(typed.clone())));
        let mut got = vec![0; INPUT_MAX];
        within("ввод", far.read_exact(&mut got)).await.unwrap();
        assert!(got == typed);
        assert!(link.flow.lock().input.capacity() <= CHUNK);
    }

    // Повтор буфера — порциями: окно подтверждает его по частям (B27). Мутация: половины буфера —
    // целиком → красный.
    #[tokio::test(start_paused = true)]
    async fn session_replay_in_parts() {
        let mut p = Pair::new();
        drop(p.hub.attach(by("A")).await);
        let data = bytes(RING + 100_000);
        let mut far = p.far();
        far.write_all(&data).await.unwrap();
        sleep(SEC).await;
        let mut link = p.hub.attach(by("A")).await.ok().unwrap();
        let mut got = Vec::new();
        while let Ok(Out::Bytes(b)) = link.out.try_recv() {
            assert!(b.len() <= PART, "{}", b.len());
            got.extend_from_slice(&b);
        }
        assert!(got == data[link.hello.from as usize..]);
    }

    // Строки — целиком: лишнему в них неоткуда взяться. Мутация: `sid` в строке о создании → красный.
    #[tokio::test]
    async fn session_log_has_no_secrets_b33() {
        let (hub, _p, _k) = sh(EVAL);
        log::take_lines();
        let mut a = Win::new(&hub, by("CLIENTX")).await;
        a.until("R").await;
        // `exec`: оболочка, читающая терминал, может выйти и по отказу чтения, а не по SIGHUP.
        a.say("echo hunter2; exec sleep 1000\n");
        a.until("hunter2").await;
        let mut b = Win::new(&hub, take("CLIENTY")).await;
        b.until("hunter2").await;
        within("close", hub.close(&b.sid(), "CLIENTY")).await;
        let mut c = Win::new(&hub, by("CLIENTX")).await;
        c.until("R").await;
        c.say("exit 3\n");
        c.exit().await;
        // Строка о выходе — раньше ответа на следующую команду.
        hub.close("", "").await;
        assert_eq!(
            log::take_lines(),
            [
                "I сеанс создан",
                "I подключение",
                "I перехват",
                "I сеанс завершён: сигнал 1, причина: закрыт со страницы",
                "I сеанс создан",
                "I подключение",
                "I сеанс завершён: код 3, причина: выход оболочки",
            ]
        );
    }
}
