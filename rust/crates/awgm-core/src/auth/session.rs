//! Сессии входа (B6): аренды потоков (П10), билеты WebSocket (П16), файл состояния (П8, П9).
//! Токен и билет хранятся хэшами. `Debug` у сессий, аренд и ответа поиска нет намеренно.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tokio::time::Instant;

use super::limit::Stamp;
use crate::log;
use crate::sys::sync::lock;

pub const COOKIE: &str = "awgm_session";

/// Сессий разом, лишняя вытесняет самую давнюю: клиент, который входит заново на каждый запрос, иначе
/// копил бы их до конца срока, а каждый вход пишет файл целиком.
const SESSIONS: usize = 64;

const TICKET_TTL: Duration = Duration::from_secs(30);
/// Живых билетов на сессию.
const TICKETS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Router,
    Entware,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Who {
    pub login: String,
    pub method: Method,
}

pub enum Lookup {
    Live(Lease),
    Gone,
}

/// Право потока жить: кончается вместе с сессией, у вошедшего по ключу — вместе с ключом.
#[derive(Clone)]
pub struct Lease {
    /// Значений не несёт: конец — закрытие канала, а отправитель живёт в самой сессии. Удалить её, не
    /// кончив аренд, нельзя.
    end: watch::Receiver<()>,
    /// У ключа срока нет — продлевать нечего.
    session: Option<(Sessions, String)>,
}

impl Lease {
    /// Готова сразу, если конец уже наступил.
    pub fn ended(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let mut end = self.end.clone();
        async move { while end.changed().await.is_ok() {} }
    }

    /// Продлевает сессию; кончившуюся не возвращает.
    pub fn touch(&self) {
        if let Some((sessions, id)) = &self.session {
            let now = Instant::now();
            if let Some(s) = sessions.state().alive(id, now) {
                s.seen = now;
            }
        }
    }
}

#[derive(Clone)]
pub struct Sessions(Arc<Mutex<State>>);

struct State {
    path: PathBuf,
    /// Секунды `CLOCK_BOOTTIME`: часы файла (П9).
    boot: fn() -> u64,
    /// Открыт с загрузки: чтение из открытого не отказывает, а `create` отказать не может.
    urandom: File,
    ttl: Duration,
    /// По sha256 токена.
    live: HashMap<String, Session>,
    /// Последние известные отказы роутера: файл общий, вход и выход пишут его целиком.
    router_fails: Vec<Stamp>,
    /// Отправитель аренд вошедших по ключу.
    key: watch::Sender<()>,
    /// Будит задачу истечения; закрыт — задача кончается.
    wake: watch::Sender<()>,
    #[cfg(test)]
    sweeps: usize,
}

struct Session {
    who: Who,
    seen: Instant,
    /// sha256 билета и когда выдан; старшие — первыми.
    tickets: VecDeque<(String, Instant)>,
    end: watch::Sender<()>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    sessions: Vec<SavedSession>,
    router_failures: Vec<Stamp>,
}

#[derive(Serialize, Deserialize)]
struct SavedSession {
    id: String,
    login: String,
    method: Method,
    seen: u64,
}

/// Оставляет не больше `max` сессий, обратившихся последними.
fn evict(live: &mut HashMap<String, Session>, max: usize) {
    while live.len() > max {
        let Some(idlest) = live.iter().min_by_key(|(_, s)| s.seen).map(|(id, _)| id.clone()) else { break };
        live.remove(&idlest);
    }
}

impl Sessions {
    /// Нужен tokio-рантайм: здесь стартует задача истечения. Отметки отказов роутера — ограничителю.
    pub fn load(path: PathBuf, ttl: Duration, boot: fn() -> u64) -> (Sessions, Vec<Stamp>) {
        let mut saved = read(&path).unwrap_or_else(|e| {
            log::warn(format_args!("вход: {}: {e}; сессии и отметки отказов роутера начаты заново", path.display()));
            Saved::default()
        });
        let (now, uptime) = (Instant::now(), boot());
        // Отметка из будущего — не от этой загрузки роутера.
        saved.router_failures.retain(|s| s.at <= uptime);
        let live = saved.sessions.into_iter().filter_map(|s| {
            let idle = uptime.checked_sub(s.seen).map(Duration::from_secs).filter(|idle| *idle < ttl)?;
            Some((s.id, Session::new(Who { login: s.login, method: s.method }, now.checked_sub(idle)?)))
        });
        let mut live = live.collect();
        evict(&mut live, SESSIONS);
        let (wake, woken) = watch::channel(());
        let sessions = Sessions(Arc::new(Mutex::new(State {
            path,
            boot,
            urandom: File::open("/dev/urandom").expect("/dev/urandom есть всегда: его читает и старт ядра"),
            ttl,
            live,
            router_fails: saved.router_failures.clone(),
            key: watch::Sender::new(()),
            wake,
            #[cfg(test)]
            sweeps: 0,
        })));
        tokio::spawn(expire(Arc::downgrade(&sessions.0), woken));
        (sessions, saved.router_failures)
    }

    /// Токен новой сессии; прежняя сессия этого браузера (`replaces`) завершается.
    pub fn create(&self, who: Who, replaces: Option<&str>) -> String {
        let mut st = self.state();
        if let Some(old) = replaces {
            st.live.remove(&hash(old));
        }
        evict(&mut st.live, SESSIONS - 1);
        let token = st.secret();
        st.live.insert(hash(&token), Session::new(who, Instant::now()));
        st.wake.send_replace(());
        st.write_or_warn();
        token
    }

    /// Обращение: продлевает сессию — в памяти.
    pub fn lookup(&self, token: &str) -> Lookup {
        self.enter(&mut self.state(), hash(token))
    }

    /// То же без продления.
    pub fn peek(&self, token: &str) -> Option<Who> {
        self.state().alive(&hash(token), Instant::now()).map(|s| s.who.clone())
    }

    pub fn end(&self, token: &str) {
        let mut st = self.state();
        if st.live.remove(&hash(token)).is_some() {
            st.write_or_warn();
        }
    }

    /// Новый срок — и открытым сессиям, от последнего обращения. Истёкшие по прежнему уходят и из
    /// файла: чтение мерит их новым сроком, и больший вернул бы их.
    pub fn set_ttl(&self, ttl: Duration) {
        let mut st = self.state();
        st.sweep();
        st.ttl = ttl;
        st.wake.send_replace(());
        st.write_or_warn();
    }

    /// Аренда вошедшего по ключу. Брать до сверки ключа: взятая после неё пережила бы отзыв,
    /// случившийся между ними.
    pub fn key_lease(&self) -> Lease {
        Lease { end: self.state().key.subscribe(), session: None }
    }

    /// Ключ сменён или отозван; звать после записи нового.
    pub fn rotate_key(&self) {
        self.state().key = watch::Sender::new(());
    }

    /// 32 случайных байта, hex.
    pub fn random(&self) -> String {
        self.state().secret()
    }

    /// Пишет файл с новыми отметками отказов роутера. Отказ записи оставляет их в памяти, говорит о
    /// нём вызывающий.
    pub fn save(&self, router_fails: &[Stamp]) -> io::Result<()> {
        let mut st = self.state();
        st.router_fails = router_fails.to_vec();
        st.write()
    }

    /// Билет на одно рукопожатие WebSocket (П16); `None` — сессии нет. Лишний вытесняет старший.
    pub fn ticket(&self, token: &str) -> Option<String> {
        let mut st = self.state();
        let (ticket, now) = (st.secret(), Instant::now());
        let s = st.alive(&hash(token), now)?;
        if s.tickets.len() == TICKETS {
            s.tickets.pop_front();
        }
        s.tickets.push_back((hash(&ticket), now));
        Some(ticket)
    }

    /// Гасит билет; рукопожатие — такое же обращение, как запрос с токеном.
    pub fn redeem(&self, ticket: &str) -> Lookup {
        let (mut st, ticket) = (self.state(), hash(ticket));
        let found = st.live.iter_mut().find_map(|(id, s)| {
            let at = s.tickets.iter().position(|(t, _)| *t == ticket)?;
            let (_, issued) = s.tickets.remove(at)?;
            Some((id.clone(), issued))
        });
        match found {
            Some((id, issued)) if issued.elapsed() <= TICKET_TTL => self.enter(&mut st, id),
            _ => Lookup::Gone,
        }
    }

    fn enter(&self, st: &mut State, id: String) -> Lookup {
        let now = Instant::now();
        let Some(s) = st.alive(&id, now) else { return Lookup::Gone };
        s.seen = now;
        Lookup::Live(Lease { end: s.end.subscribe(), session: Some((self.clone(), id)) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0)
    }
}

impl Session {
    fn new(who: Who, seen: Instant) -> Session {
        Session { who, seen, tickets: VecDeque::new(), end: watch::Sender::new(()) }
    }
}

impl State {
    /// Сессия, срок которой не вышел: задача истечения могла ещё не проснуться.
    fn alive(&mut self, id: &str, now: Instant) -> Option<&mut Session> {
        if self.live.get(id).is_some_and(|s| now - s.seen >= self.ttl) {
            self.live.remove(id);
        }
        self.live.get_mut(id)
    }

    /// Убирает истёкшие; когда выйдет ближайший срок. Файл не пишется: просроченное отбросит чтение, а
    /// перед сменой срока его запишет `set_ttl`.
    fn sweep(&mut self) -> Option<Instant> {
        #[cfg(test)]
        {
            self.sweeps += 1;
        }
        let (now, ttl) = (Instant::now(), self.ttl);
        self.live.retain(|_, s| now - s.seen < ttl);
        self.live.values().map(|s| s.seen + ttl).min()
    }

    fn secret(&self) -> String {
        secret(&self.urandom)
    }

    /// Файл — вход в сессию не держит: она уже в памяти.
    fn write_or_warn(&self) {
        if let Err(e) = self.write() {
            log::warn(format_args!("вход: {}: {e}; сессии — только в памяти", self.path.display()));
        }
    }

    /// Файл в tmpfs: пишется прямо на рантайме и без fsync. Под замком — записи идут по порядку.
    fn write(&self) -> io::Result<()> {
        let (now, uptime) = (Instant::now(), (self.boot)());
        let sessions = self.live.iter().map(|(id, s)| SavedSession {
            id: id.clone(),
            login: s.who.login.clone(),
            method: s.who.method,
            seen: uptime.saturating_sub((now - s.seen).as_secs()),
        });
        let bytes = serde_json::to_vec(&Saved { sessions: sessions.collect(), router_failures: self.router_fails.clone() })?;
        if let Some(dir) = self.path.parent() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let part = part(&self.path);
        // След оборванной записи: `create_new` на нём отказал бы.
        let _ = std::fs::remove_file(&part);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
        let r = f.write_all(&bytes).and_then(|()| std::fs::rename(&part, &self.path));
        if r.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        r
    }
}

fn part(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".part");
    p.into()
}

/// Снимает файл состояния и след оборванной записи; их нет — не отказ.
pub fn remove(path: &Path) -> io::Result<()> {
    for p in [path, &part(path)] {
        match std::fs::remove_file(p) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Файла нет — пустое состояние. Текст отказа — без значений из файла: в нём хэши.
fn read(path: &Path) -> Result<Saved, String> {
    match std::fs::read(path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("строка {}, колонка {}: не разобран", e.line(), e.column())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Saved::default()),
        Err(e) => Err(e.to_string()),
    }
}

/// Истечение (П10): спит до ближайшего срока. Продление не будит — после сна срок считается заново.
async fn expire(state: Weak<Mutex<State>>, mut woken: watch::Receiver<()>) {
    while let Some(next) = state.upgrade().map(|s| lock(&s).sweep()) {
        let due = async {
            match next {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = due => {}
            // Ошибка — состояния больше нет: цикл кончится сам.
            _ = woken.changed() => {}
        }
    }
}

/// 32 случайных байта, hex.
pub(crate) fn secret(mut urandom: &File) -> String {
    let mut b = [0; 32];
    urandom.read_exact(&mut b).expect("чтение /dev/urandom не отказывает");
    hex(&b)
}

fn hash(secret: &str) -> String {
    hex(&Sha256::digest(secret))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
