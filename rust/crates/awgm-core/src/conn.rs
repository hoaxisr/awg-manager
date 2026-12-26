//! Соединения панели (B14–B18): одно обслуживание для всех её слушателей, чтобы клиент без входа не занял ядро.
//! Заголовки — за срок, он же и на простой между запросами; мест — два запаса: сети и самого роутера. Нет места —
//! соединение ждёт в очереди ядра Linux. Поток, ответ и туннель под срок не попадают.

use std::collections::HashMap;
use std::future::poll_fn;
use std::net::{Ipv4Addr, SocketAddr};
use std::os::fd::AsRawFd;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::ConnectInfo;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpStream;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinHandle;
use tower_service::Service;

use crate::auth::limit::{ClientKey, Peer};
use crate::ingress;
use crate::module::proxy::Watched;
use crate::sys::accept::Acceptor;

/// Мест соединениям из сети и с самого роутера (KeenDNS, команды ядра): сеть не займёт места роутера. Числа — до
/// замера на KN-1810.
pub const LAN_MAX: usize = 40;
pub const LOCAL_MAX: usize = 24;
/// С одного адреса сети; у браузера — до 6 на вкладку.
pub const PER_ADDR_MAX: usize = 24;
/// На заголовки запроса и на простой между запросами.
pub const HEADERS_WAIT: Duration = Duration::from_secs(5);
/// Столько клиент может не подтверждать отправленное ему.
pub const USER_TIMEOUT_MS: libc::c_int = 30_000;
/// Чтение hyper, не больше; заголовки длиннее — 431. Без предела память соединения — до 400 КиБ.
const BUF: usize = 16 * 1024;
/// Панель: сокет, файл раздачи, сокет модуля; вход публикаций: клиент и цель; 256 — ядро, модули, `core.sock`, RCI.
pub const NOFILE_NEED: u64 = ((LAN_MAX + LOCAL_MAX) * 3 + ingress::MAX_CONNS * 2 + 256) as u64;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub lan: usize,
    pub local: usize,
    pub per_addr: usize,
}

impl Limits {
    pub const PANEL: Limits = Limits { lan: LAN_MAX, local: LOCAL_MAX, per_addr: PER_ADDR_MAX };
}

#[derive(Clone)]
pub struct Conns {
    x: Arc<Inner>,
}

struct Inner {
    app: Router,
    lan: Arc<Semaphore>,
    local: Arc<Semaphore>,
    per_addr: usize,
    /// Занятые места по клиентам.
    open: Mutex<HashMap<ClientKey, usize>>,
    /// Место освободилось — и дескриптор.
    freed: Notify,
    /// Остановка. Приёмник — у каждого соединения, пока его обслуживает HTTP.
    stop: watch::Sender<bool>,
}

/// Место одного соединения, до его конца — и конца его туннеля.
pub(crate) struct Slot {
    x: Arc<Inner>,
    key: ClientKey,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = lock(&self.x.open);
        if let Some(n) = open.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.key);
            }
        }
        drop(open);
        self.x.freed.notify_waiters();
    }
}

/// Замок не держится через `await`; отравление — паника в коротком участке, данные годны.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Conns {
    pub fn new(app: Router, limits: Limits) -> Conns {
        let [lan, local] = [limits.lan, limits.local].map(|n| Arc::new(Semaphore::new(n)));
        Conns { x: Arc::new(Inner { app, lan, local, per_addr: limits.per_addr, open: Mutex::default(), freed: Notify::new(), stop: watch::Sender::new(false) }) }
    }

    /// Приём, пока задачу не снимут: адрес свободен, когда она кончилась. Принятые соединения её переживают.
    pub fn accept(&self, at: Acceptor) -> JoinHandle<()> {
        tokio::spawn(self.clone().run(at))
    }

    /// Плавная остановка: простаивающие соединения закрываются, идущие запросы дожидаются. Приём к этому времени
    /// снят; открытые туннели не в счёт.
    pub async fn drain(self) {
        self.x.stop.send_replace(true);
        self.x.stop.closed().await;
    }

    #[cfg(test)]
    pub fn open(&self) -> usize {
        lock(&self.x.open).values().sum()
    }

    async fn run(self, at: Acceptor) {
        let pool = if at.local_addr().is_ok_and(|a| a.ip().is_loopback()) { &self.x.local } else { &self.x.lan };
        let mut http = http1::Builder::new();
        http.timer(TokioTimer::new()).header_read_timeout(HEADERS_WAIT).max_buf_size(BUF);
        // Запас не закрывается.
        while let Ok(held) = pool.clone().acquire_owned().await {
            let (s, remote) = loop {
                tokio::select! {
                    got = poll_fn(|cx| at.poll_accept(cx)) => break got,
                    // Приёму могло не хватить дескриптора — теперь он есть.
                    () = self.x.freed.notified() => {}
                }
            };
            let Ok(s) = s.set_nonblocking(true).and_then(|()| TcpStream::from_std(s)) else { continue };
            // Свой адрес принятого соединения известен всегда; иначе — не «за прокси»: у прямых правила строже.
            let local = s.local_addr().unwrap_or(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
            let peer = Peer { remote, local };
            let Some(slot) = self.place(&peer, held) else { continue };
            tune(&s);
            let app = self.x.app.clone();
            let serve = service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                req.extensions_mut().insert(ConnectInfo(peer));
                req.extensions_mut().insert(slot.clone());
                app.clone().call(req)
            });
            let conn = http.serve_connection(TokioIo::new(Watched::new(s)), serve).with_upgrades();
            // Приёмник — до запуска задачи: остановка ждёт и её.
            let mut stop = self.x.stop.subscribe();
            tokio::spawn(async move {
                let mut conn = pin!(conn);
                tokio::select! {
                    _ = conn.as_mut() => return,
                    _ = stop.wait_for(|on| *on) => conn.as_mut().graceful_shutdown(),
                }
                let _ = conn.await;
            });
        }
    }

    /// Место принятому соединению; `held` — из запаса слушателя. Пришедшее с самого роутера занимает место роутера и
    /// на адресе сети: KeenDNS приходит и туда. `None` — закрыть сразу.
    fn place(&self, peer: &Peer, held: OwnedSemaphorePermit) -> Option<Arc<Slot>> {
        let (x, key) = (&self.x, ClientKey::of(peer));
        let router = key == ClientKey::Proxy;
        let permit = if router && !Arc::ptr_eq(held.semaphore(), &x.local) { x.local.clone().try_acquire_owned().ok()? } else { held };
        let mut open = lock(&x.open);
        let n = open.entry(key).or_default();
        // Своих адресов у пришедших через прокси роутера здесь нет — и счёта по адресу тоже.
        if !router && *n >= x.per_addr {
            return None;
        }
        *n += 1;
        drop(open);
        Some(Arc::new(Slot { x: x.clone(), key, _permit: permit }))
    }
}

/// B17: клиент, который не читает ответ, теряет соединение — срок считает ядро Linux. Действует и после `Upgrade`.
/// На ядре 4.9 с этим сроком число проб keepalive не действует: молчащее соединение рвётся после первой пробы без
/// ответа, около 70 с. Терминал и поток событий переподключаются сами.
fn tune(s: &TcpStream) {
    let ms = USER_TIMEOUT_MS;
    // SAFETY: дескриптор открыт, пока жив `s`; `ms` живёт весь вызов, длина — его. Отказа у TCP-сокета с этим
    // значением не бывает.
    unsafe { libc::setsockopt(s.as_raw_fd(), libc::IPPROTO_TCP, libc::TCP_USER_TIMEOUT, (&raw const ms).cast(), size_of_val(&ms) as libc::socklen_t) };
}

/// Хватит ли процессу дескрипторов (B18).
#[derive(Debug, PartialEq, Eq)]
pub enum Nofile {
    Enough,
    Raised { to: u64 },
    Short { have: u64 },
}

fn nofile_plan(soft: u64, hard: u64, need: u64) -> Nofile {
    if soft >= need {
        Nofile::Enough
    } else if hard >= need {
        Nofile::Raised { to: need }
    } else {
        Nofile::Short { have: hard }
    }
}

/// Мягкий предел — до `need` или сколько позволит жёсткий. Поднятый наследуют и процессы модулей.
pub fn ensure_nofile(need: u64) -> Nofile {
    let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `r` — наша живая rlimit, больше вызов ничего не пишет.
    let rc = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) };
    assert_eq!(rc, 0, "RLIMIT_NOFILE есть в каждом Linux");
    let plan = nofile_plan(r.rlim_cur, r.rlim_max, need);
    if let Nofile::Raised { to: n } | Nofile::Short { have: n } = plan {
        let have = std::mem::replace(&mut r.rlim_cur, n);
        // SAFETY: `r` — наша живая rlimit, вызов её только читает.
        if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &r) } != 0 {
            return Nofile::Short { have };
        }
    }
    plan
}

#[cfg(test)]
#[path = "conn_tests.rs"]
pub(crate) mod tests;
