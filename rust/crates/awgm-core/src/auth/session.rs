//! Сессии входа (B6): аренды потоков (П10), билеты WebSocket (П16), файл состояния (П8, П9).
//! Токен и билет хранятся хэшами. `Debug` у сессий, аренд и ответа поиска нет намеренно.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tokio::time::Instant;

use super::limit::Stamp;
use crate::log;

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
    Live(Who, Lease),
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

#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 10"))]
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
        Lookup::Live(s.who.clone(), Lease { end: s.end.subscribe(), session: Some((self.clone(), id)) })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        guard(&self.0)
    }
}

fn guard(st: &Mutex<State>) -> MutexGuard<'_, State> {
    st.lock().unwrap_or_else(PoisonError::into_inner)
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

    /// 32 случайных байта, hex.
    fn secret(&self) -> String {
        let mut b = [0; 32];
        (&self.urandom).read_exact(&mut b).expect("чтение /dev/urandom не отказывает");
        hex(&b)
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
    while let Some(next) = state.upgrade().map(|s| guard(&s).sweep()) {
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

fn hash(secret: &str) -> String {
    hex(&Sha256::digest(secret))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use serde_json::{Value, json};
    use std::cell::Cell;
    use std::future::poll_fn;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::pin::{Pin, pin};
    use std::task::Poll;
    use tokio::task::yield_now;
    use tokio::time::timeout;

    const HOUR: Duration = Duration::from_secs(3600);

    thread_local! {
        static BOOT: Cell<u64> = const { Cell::new(1_000_000) };
    }

    fn boot() -> u64 {
        BOOT.get()
    }

    /// Идут обои часы: памяти и файла.
    async fn pass(secs: u64) {
        BOOT.set(BOOT.get() + secs);
        tokio::time::advance(Duration::from_secs(secs)).await;
        yield_now().await;
    }

    fn who(login: &str) -> Who {
        Who { login: login.into(), method: Method::Router }
    }

    /// Каталога состояния ещё нет: его создаёт первая запись.
    fn path(d: &Path) -> PathBuf {
        d.join("run/auth.json")
    }

    fn open(d: &Path) -> Sessions {
        Sessions::load(path(d), HOUR, boot).0
    }

    fn live(l: Lookup) -> Option<(Who, Lease)> {
        match l {
            Lookup::Live(w, l) => Some((w, l)),
            Lookup::Gone => None,
        }
    }

    fn lease(s: &Sessions, token: &str) -> Lease {
        live(s.lookup(token)).unwrap().1
    }

    fn file(d: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(path(d)).unwrap()).unwrap()
    }

    /// Один опрос.
    async fn ready(mut f: Pin<&mut impl Future<Output = ()>>) -> bool {
        poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx).is_ready())).await
    }

    /// Сколько ждали конца аренды; не дольше суток.
    async fn until_end(l: &Lease) -> Duration {
        let t = Instant::now();
        timeout(24 * HOUR, l.ended()).await.expect("аренда не кончилась");
        t.elapsed()
    }

    /// Таймер tokio округляет до миллисекунды вверх.
    fn about(got: Duration, want: Duration) {
        assert!(got >= want && got < want + Duration::from_millis(10), "{got:?} вместо {want:?}");
    }

    /// Запись файла отказывает (и у root): на месте временного — непустой каталог.
    fn break_writes(d: &Path) -> PathBuf {
        let part = d.join("run/auth.json.part");
        std::fs::create_dir_all(part.join("x")).unwrap();
        part
    }

    #[tokio::test(start_paused = true)]
    async fn session_slides_on_lookup() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        pass(59 * 60).await;
        assert_eq!(live(s.lookup(&t)).unwrap().0, who("admin"));
        pass(59 * 60).await;
        assert!(s.peek(&t).is_some());
        pass(2 * 60).await;
        assert!(live(s.lookup(&t)).is_none());
        assert!(live(s.lookup("чужой")).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn session_peek_does_not_slide() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        pass(59 * 60).await;
        assert_eq!(s.peek(&t), Some(who("admin")));
        pass(2 * 60).await;
        assert_eq!(s.peek(&t), None);
    }

    // Задача истечения ещё не просыпалась: срок сверяет само обращение, а продление кончившуюся
    // сессию не возвращает.
    #[tokio::test(start_paused = true)]
    async fn session_expired_is_gone_before_the_sweep() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        let l = lease(&s, &t);
        pass(30 * 60).await;
        s.set_ttl(Duration::from_secs(10 * 60));
        l.touch();
        assert_eq!(s.peek(&t), None);
        assert!(live(s.lookup(&t)).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn session_lease_ends_on_end_expiry_and_ttl_change() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        // Выход.
        let t = s.create(who("admin"), None);
        let mut f = pin!(lease(&s, &t).ended());
        assert!(!ready(f.as_mut()).await);
        s.end(&t);
        assert!(ready(f.as_mut()).await);
        assert!(live(s.lookup(&t)).is_none());
        // Истечение: обращений нет, кончает задача. Она уже спит, и без срока: сессий нет.
        yield_now().await;
        let l = lease(&s, &s.create(who("admin"), None));
        assert!(!ready(pin!(l.ended())).await);
        about(until_end(&l).await, HOUR);
        // Смена срока: считается от последнего обращения; кому ещё не вышел — живёт до нового.
        let l = lease(&s, &s.create(who("admin"), None));
        pass(30 * 60).await;
        s.set_ttl(2 * HOUR);
        about(until_end(&l).await, Duration::from_secs(90 * 60));
        let l = lease(&s, &s.create(who("admin"), None));
        pass(30 * 60).await;
        assert!(!ready(pin!(l.ended())).await);
        s.set_ttl(Duration::from_secs(10 * 60));
        about(until_end(&l).await, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn session_lease_ready_if_ended_before_first_poll() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        let l = lease(&s, &t);
        let before = l.ended();
        s.end(&t);
        assert!(ready(pin!(before)).await);
        assert!(ready(pin!(l.ended())).await);
    }

    #[tokio::test(start_paused = true)]
    async fn session_lease_touch_slides() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        let l = lease(&s, &t);
        pass(59 * 60).await;
        l.touch();
        pass(59 * 60).await;
        assert!(s.peek(&t).is_some());
        about(until_end(&l).await, Duration::from_secs(60));
    }

    #[tokio::test(start_paused = true)]
    async fn session_expiry_task_not_woken_by_slide() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        yield_now().await;
        let before = s.state().sweeps;
        assert!(before > 0);
        pass(30 * 60).await;
        for _ in 0..1000 {
            assert!(live(s.lookup(&t)).is_some());
            yield_now().await;
        }
        assert_eq!(s.state().sweeps, before);
        // Срок — от последнего обращения, хотя спать задача легла до продления.
        let l = lease(&s, &t);
        about(until_end(&l).await, HOUR);
    }

    #[tokio::test(start_paused = true)]
    async fn session_relogin_ends_previous() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let old = s.create(who("admin"), None);
        let l = lease(&s, &old);
        let new = s.create(who("root"), Some(&old));
        assert!(live(s.lookup(&old)).is_none());
        assert!(ready(pin!(l.ended())).await);
        assert_eq!(s.peek(&new), Some(who("root")));
        assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 1);
        // Чужая cookie никого не завершает.
        s.create(who("admin"), Some("чужой"));
        assert!(s.peek(&new).is_some());
        assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn session_write_failure_keeps_login() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let part = break_writes(&d);
        log::take_lines();
        let t = s.create(who("admin"), None);
        assert!(live(s.lookup(&t)).is_some());
        let lines = log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("W вход: ") && !lines[0].contains(&t) && !lines[0].contains(&hash(&t)), "{lines:?}");
        // Уровень этому отказу даёт вызывающий.
        let stamps = [Stamp { at: 7, proxy: true }];
        assert!(s.save(&stamps).is_err());
        assert!(log::take_lines().is_empty());
        // Отметка осталась в памяти: её запишет следующий вход.
        std::fs::remove_dir_all(part).unwrap();
        s.create(who("admin"), None);
        assert_eq!(file(&d)["routerFailures"], json!([{"at": 7, "proxy": true}]));
    }

    // След записи, оборванной на середине.
    #[tokio::test(start_paused = true)]
    async fn session_stale_temp_file_does_not_block_writes() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        std::fs::create_dir_all(d.join("run")).unwrap();
        std::fs::write(d.join("run/auth.json.part"), "{обрыв").unwrap();
        s.save(&[]).unwrap();
        assert_eq!(file(&d), json!({"sessions": [], "routerFailures": []}));
        assert_eq!(std::fs::read_dir(d.join("run")).unwrap().count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn session_count_capped_by_dropping_idlest() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let mut t = Vec::new();
        for _ in 0..64 {
            t.push(s.create(who("admin"), None));
            pass(1).await;
        }
        assert!(t.iter().all(|t| s.peek(t).is_some()));
        // Первая создана раньше всех, но к ней обращались: самая давняя теперь вторая.
        let (idle, ticket) = (lease(&s, &t[1]), s.ticket(&t[1]).unwrap());
        for t in t[2..].iter().chain([&t[0]]) {
            pass(1).await;
            s.lookup(t);
        }
        t.push(s.create(who("admin"), None));
        assert_eq!(s.peek(&t[1]), None);
        assert!(ready(pin!(idle.ended())).await);
        assert!(live(s.redeem(&ticket)).is_none());
        t.remove(1);
        assert!(t.iter().all(|t| s.peek(t).is_some()));
        assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 64);
        // Повторный вход занимает место своей прежней сессии, а не чужое.
        let last = t.pop().unwrap();
        t.push(s.create(who("admin"), Some(&last)));
        assert!(t.iter().all(|t| s.peek(t).is_some()));
    }

    #[tokio::test(start_paused = true)]
    async fn session_restore_keeps_64_latest() {
        let d = TmpDir::new("sess");
        // Порядок в файле случаен; отметки из будущего места не занимают.
        let names: Vec<_> = (0..70).map(|i| format!("т{i}")).collect();
        let age = |i: usize| (i as u64 * 37) % 70;
        let mut seen: Vec<_> = names.iter().enumerate().map(|(i, t)| (t.as_str(), boot() - age(i))).collect();
        seen.push(("будущая", boot() + 1));
        seed(&d, &seen, json!([]));
        let s = open(&d);
        assert_eq!(s.state().live.len(), 64);
        for (i, t) in names.iter().enumerate() {
            assert_eq!(s.peek(t).is_some(), age(i) < 64, "{t}");
        }
    }

    // Мутация: спать до самого позднего срока → аренда ранней живёт лишние полчаса, красный.
    #[tokio::test(start_paused = true)]
    async fn session_each_expires_in_its_own_time() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let early = lease(&s, &s.create(who("admin"), None));
        pass(30 * 60).await;
        let late = lease(&s, &s.create(who("admin"), None));
        about(until_end(&early).await, HOUR / 2);
        about(until_end(&late).await, HOUR / 2);
    }

    // Ни входа, ни смены срока после старта нет: задачу никто не будит.
    #[tokio::test(start_paused = true)]
    async fn session_restored_expires_in_time() {
        let d = TmpDir::new("sess");
        seed(&d, &[("прежняя", boot() - 600)], json!([]));
        let s = open(&d);
        let l = lease(&s, "прежняя");
        about(until_end(&l).await, HOUR);
    }

    #[tokio::test(start_paused = true)]
    async fn session_longer_ttl_does_not_revive_expired() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let old = s.create(who("admin"), None);
        pass(30 * 60).await;
        let t = s.create(who("root"), None);
        pass(31 * 60).await;
        // Из памяти ушла, в файле осталась; ядро падает сразу после смены срока.
        assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 2);
        s.set_ttl(2 * HOUR);
        let s = Sessions::load(path(&d), 2 * HOUR, boot).0;
        assert_eq!(s.peek(&old), None);
        assert_eq!(s.peek(&t), Some(who("root")));
        // Срок вышел, а задача истечения ещё не просыпалась: сессия и в памяти.
        s.state().live.get_mut(&hash(&t)).unwrap().seen -= 2 * HOUR;
        s.set_ttl(4 * HOUR);
        assert_eq!(s.peek(&t), None);
    }

    // Недописанное (tmpfs полна) место не держит.
    #[tokio::test(start_paused = true)]
    async fn session_failed_write_leaves_no_temp_file() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        std::fs::create_dir_all(path(&d)).unwrap();
        assert!(s.save(&[]).is_err());
        assert_eq!(std::fs::read_dir(d.join("run")).unwrap().count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn ticket_single_use_bound_and_short() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let (a, b) = (s.create(who("admin"), None), s.create(who("root"), None));
        assert_eq!(s.ticket("чужой"), None);
        assert!(live(s.redeem("чужой")).is_none());
        // Один раз и той сессией, которой выдан.
        let (ta, tb) = (s.ticket(&a).unwrap(), s.ticket(&b).unwrap());
        assert_eq!(live(s.redeem(&ta)).unwrap().0, who("admin"));
        assert_eq!(live(s.redeem(&tb)).unwrap().0, who("root"));
        assert!(live(s.redeem(&ta)).is_none());
        // Срок.
        let (on_time, late) = (s.ticket(&a).unwrap(), s.ticket(&a).unwrap());
        pass(30).await;
        assert!(live(s.redeem(&on_time)).is_some());
        pass(1).await;
        assert!(live(s.redeem(&late)).is_none());
        // Девятый вытесняет старший — своей сессии, не чужой.
        let other = s.ticket(&b).unwrap();
        let nine: Vec<_> = (0..9).map(|_| s.ticket(&a).unwrap()).collect();
        assert!(live(s.redeem(&nine[0])).is_none());
        assert!(nine[1..].iter().all(|t| live(s.redeem(t)).is_some()));
        assert!(live(s.redeem(&other)).is_some());
        // Хранится хэш.
        let t = s.ticket(&a).unwrap();
        assert_eq!(s.state().live[&hash(&a)].tickets, [(hash(&t), Instant::now())]);
        // Сессия кончилась — билет тоже.
        s.end(&a);
        assert!(live(s.redeem(&t)).is_none());
        assert_eq!(s.ticket(&a), None);
    }

    #[tokio::test(start_paused = true)]
    async fn ticket_redeem_slides_and_leases_the_session() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        pass(3590).await;
        let ticket = s.ticket(&t).unwrap();
        pass(5).await;
        let l = live(s.redeem(&ticket)).unwrap().1;
        pass(3590).await;
        assert!(s.peek(&t).is_some());
        s.end(&t);
        assert!(ready(pin!(l.ended())).await);
    }

    #[tokio::test(start_paused = true)]
    async fn session_survives_restart() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let w = Who { login: "root".into(), method: Method::Entware };
        let (t, ended) = (s.create(w.clone(), None), s.create(who("admin"), None));
        s.end(&ended);
        pass(30 * 60).await;
        // Без остановки: в файле — время входа.
        assert_eq!(open(&d).peek(&t), Some(w.clone()));
        assert_eq!(open(&d).peek(&ended), None);
        // Остановка сохраняет продления, но не считается обращением.
        s.lookup(&t);
        pass(10 * 60).await;
        s.save(&[]).unwrap();
        pass(49 * 60).await;
        let s = open(&d);
        assert_eq!(s.peek(&t), Some(w));
        // Простой ядра в срок входит.
        pass(2 * 60).await;
        assert_eq!(s.peek(&t), None);
    }

    #[tokio::test(start_paused = true)]
    async fn session_file_has_no_token() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        let ticket = s.ticket(&t).unwrap();
        s.save(&[]).unwrap();
        let text = std::fs::read_to_string(path(&d)).unwrap();
        for secret in [&t, &ticket] {
            assert_eq!(secret.len(), 64);
            for i in 0..=64 - 16 {
                assert!(!text.contains(&secret[i..i + 16]), "{text}");
            }
        }
        assert_eq!(file(&d), json!({"sessions": [{"id": hash(&t), "login": "admin", "method": "router", "seen": boot()}], "routerFailures": []}));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode(&path(&d)), mode(&d.join("run"))), (0o600, 0o700));
    }

    fn seed(d: &Path, sessions: &[(&str, u64)], stamps: Value) {
        let sessions: Vec<_> = sessions.iter().map(|(t, seen)| json!({"id": hash(t), "login": "admin", "method": "router", "seen": seen})).collect();
        std::fs::create_dir_all(d.join("run")).unwrap();
        std::fs::write(path(d), json!({"sessions": sessions, "routerFailures": stamps}).to_string()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn session_restore_drops_expired_and_future() {
        let d = TmpDir::new("sess");
        let now = boot();
        seed(&d, &[("свежая", now - 3599), ("старая", now - 3600), ("будущая", now + 1)], json!([{"at": now, "proxy": false}, {"at": now + 1, "proxy": true}]));
        let (s, stamps) = Sessions::load(path(&d), HOUR, boot);
        assert_eq!(stamps, [Stamp { at: now, proxy: false }]);
        assert!(s.peek("свежая").is_some());
        assert_eq!(s.state().live.len(), 1);
        s.save(&stamps).unwrap();
        assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn session_unreadable_file_is_empty_state() {
        let d = TmpDir::new("sess");
        // Файла нет — первая загрузка, говорить не о чем.
        log::take_lines();
        assert!(open(&d).state().live.is_empty());
        assert!(log::take_lines().is_empty());
        std::fs::create_dir_all(d.join("run")).unwrap();
        for text in ["{не json", r#"{"sessions": "deadbeef", "routerFailures": []}"#] {
            std::fs::write(path(&d), text).unwrap();
            let ino = std::fs::metadata(path(&d)).unwrap().ino();
            let (s, stamps) = Sessions::load(path(&d), HOUR, boot);
            assert!(s.state().live.is_empty() && stamps.is_empty());
            let lines = log::take_lines();
            // Значения из файла в журнал не идут.
            assert!(lines.len() == 1 && lines[0].starts_with("W вход: ") && !lines[0].contains("deadbeef"), "{lines:?}");
            assert_eq!(std::fs::read_to_string(path(&d)).unwrap(), text);
            assert_eq!(std::fs::metadata(path(&d)).unwrap().ino(), ino);
            assert_eq!(std::fs::read_dir(d.join("run")).unwrap().count(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn session_lookup_writes_nothing() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        let gone = s.create(who("admin"), None);
        let look = || {
            let m = std::fs::metadata(path(&d)).unwrap();
            (m.ino(), m.mtime(), m.mtime_nsec(), std::fs::read(path(&d)).unwrap())
        };
        let before = look();
        for _ in 0..100 {
            pass(60).await;
            lease(&s, &t).touch();
            s.peek(&t);
            s.redeem(&s.ticket(&t).unwrap());
            s.end("чужой");
        }
        assert_eq!(s.peek(&gone), None);
        assert_eq!(look(), before);
    }

    // Файл общий: вход и выход пишут его целиком, а отметки роутера ведёт ограничитель.
    #[tokio::test(start_paused = true)]
    async fn session_writes_keep_router_failures() {
        let d = TmpDir::new("sess");
        let old = json!([{"at": boot() - 5, "proxy": true}]);
        seed(&d, &[], old.clone());
        let s = open(&d);
        let t = s.create(who("admin"), None);
        assert_eq!(file(&d)["routerFailures"], old);
        s.save(&[Stamp { at: 42, proxy: false }]).unwrap();
        s.end(&t);
        assert_eq!(file(&d), json!({"sessions": [], "routerFailures": [{"at": 42, "proxy": false}]}));
    }

    #[tokio::test(start_paused = true)]
    async fn session_key_leases_end_on_rotate() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        let t = s.create(who("admin"), None);
        let (key, session) = (s.key_lease(), lease(&s, &t));
        assert!(!ready(pin!(key.ended())).await);
        // Продлевать нечего.
        key.touch();
        s.rotate_key();
        assert!(ready(pin!(key.ended())).await);
        assert!(!ready(pin!(session.ended())).await);
        assert!(!ready(pin!(s.key_lease().ended())).await);
    }

    // Задача истечения сессий не держит. Мутация: сильная ссылка в задаче → красный.
    #[tokio::test(start_paused = true)]
    async fn session_state_dropped_with_last_handle() {
        let d = TmpDir::new("sess");
        let s = open(&d);
        s.create(who("admin"), None);
        yield_now().await;
        let state = Arc::downgrade(&s.0);
        drop(s);
        assert!(state.upgrade().is_none());
    }
}
