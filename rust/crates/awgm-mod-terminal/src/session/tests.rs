use super::*;
use std::os::unix::net::UnixStream as StdStream;

use awgm_devkit::{LIMIT, TmpDir, within};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::sleep;

use crate::pty::tests::{STAY, from_child, idle, line, to_child};

mod attach;
mod clients;
mod close;
mod exit;
mod flow;
mod lifecycle;
mod replay;

pub const SEC: Duration = Duration::from_secs(1);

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
