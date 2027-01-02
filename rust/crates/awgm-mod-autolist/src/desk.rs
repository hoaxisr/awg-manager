//! Найденное (B16–B19): только в памяти. Сюда приходят поводы, отсюда уходят проверки, сюда же — их итоги.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use awgm_proto::card::Text;
use awgm_proto::hotspot::Mac;
use serde::Serialize;
use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;

use crate::capture::{Cause, Counts, Suspect};
use crate::check::{Routed, Verdict};
use crate::data::{Data, Mode};
use crate::domain::Domain;
use crate::shoes::{Exit, Shoes};

/// Проверок в очереди; дальше поводы теряются: устройство повторит.
const QUEUE: usize = 64;
const FOUND_MAX: usize = 500;
const DEVICES_MAX: usize = 16;
const OWN_DNS_MAX: usize = 32;
const RECENT_MAX: usize = 256;
/// Столько домен не проверяется снова: ответ сайта за это время не меняется, а приложение повторяет запрос без конца.
const SETTLED: Duration = Duration::from_secs(600);
/// То же, когда о самом сайте ничего не узнано.
const UNSETTLED: Duration = Duration::from_secs(60);
/// Столько устройство может помнить прежний адрес домена, который уже добавлен.
const REMEMBERED: u64 = 3600;

/// Почему наблюдения нет, хотя всё к нему готово.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Problem {
    /// У роутера нет домашней сети.
    NoBridges,
    /// Роутер не дал слушать домашнюю сеть.
    Capture,
}

/// Сайт, который открывается только через выход.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub cause: Cause,
    pub devices: Vec<Mac>,
    /// Секунды Unix.
    pub first: u64,
    pub last: u64,
    pub times: u32,
    pub address: IpAddr,
    pub exit_ms: u64,
}

/// Устройство, которое спрашивает адреса не у роутера: правило по домену на него не действует.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnDns {
    pub domain: Domain,
    pub at: u64,
}

/// Повод, который пора проверить. Билет снимает всё, после чего ответ уже не нужен.
pub struct Job {
    pub suspect: Suspect,
    ticket: u64,
}

/// Что сменилось с прошлого сообщения панели и соседу.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Changes {
    pub state: bool,
    pub lists: bool,
}

struct Inner {
    shoes: Shoes,
    /// Выход, через который проверено найденное.
    title: Option<Text>,
    found: BTreeMap<Domain, Found>,
    own_dns: HashMap<Mac, OwnDns>,
    pending: HashMap<Domain, u64>,
    recent: HashMap<Domain, Instant>,
    routed: Routed,
    tickets: u64,
    watching: Result<bool, Problem>,
    changes: Changes,
    counts: Counts,
    lost: u64,
    dropped: u64,
}

pub struct Desk {
    inner: Mutex<Inner>,
    jobs: mpsc::Sender<Job>,
    queue: tokio::sync::Mutex<mpsc::Receiver<Job>>,
    changed: Notify,
}

/// Снимок для страницы, карточки и диагностики.
#[derive(Clone)]
pub struct View {
    pub shoes: Shoes,
    pub found: BTreeMap<Domain, Found>,
    pub own_dns: HashMap<Mac, OwnDns>,
    pub watching: Result<bool, Problem>,
    pub counts: Counts,
    pub pending: usize,
    /// Поводы, которым не нашлось места в очереди.
    pub dropped: u64,
}

impl Default for Desk {
    fn default() -> Desk {
        let (jobs, queue) = mpsc::channel(QUEUE);
        let inner = Inner {
            shoes: Shoes::Waiting,
            title: None,
            found: BTreeMap::new(),
            own_dns: HashMap::new(),
            pending: HashMap::new(),
            recent: HashMap::new(),
            routed: Routed::default(),
            tickets: 0,
            watching: Ok(false),
            changes: Changes::default(),
            counts: Counts::default(),
            lost: 0,
            dropped: 0,
        };
        Desk { inner: Mutex::new(inner), jobs, queue: tokio::sync::Mutex::new(queue), changed: Notify::new() }
    }
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Под замком только память: отравить его нечем.
        self.inner.lock().expect("найденное цело")
    }

    /// Правка под замком; сменившееся уходит сообщением ([`Desk::changes`]).
    fn edit<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        let mut d = self.lock();
        let out = f(&mut d);
        if d.changes != Changes::default() {
            self.changed.notify_one();
        }
        out
    }

    /// Ждёт перемен и забирает их; частые сливаются, пока прежние отправляются.
    pub async fn changes(&self) -> Changes {
        loop {
            let got = std::mem::take(&mut self.lock().changes);
            if got != Changes::default() {
                return got;
            }
            self.changed.notified().await;
        }
    }

    pub fn view(&self) -> View {
        let d = self.lock();
        View {
            shoes: d.shoes.clone(),
            found: d.found.clone(),
            own_dns: d.own_dns.clone(),
            watching: d.watching,
            counts: Counts { lost: d.lost, ..d.counts },
            pending: d.pending.len(),
            dropped: d.dropped,
        }
    }

    pub fn ready(&self) -> bool {
        matches!(self.lock().shoes, Shoes::Ready(_))
    }

    pub fn set_watching(&self, watching: Result<bool, Problem>) {
        self.edit(|d| {
            d.changes.state |= d.watching != watching;
            d.watching = watching;
        });
    }

    pub fn set_counts(&self, counts: Counts) {
        let mut d = self.lock();
        d.lost += counts.lost;
        d.counts = counts;
    }

    /// B17: что проверено через другой выход, об этом ничего не говорит. Пока Shoes не готов, найденное остаётся.
    pub fn set_shoes(&self, shoes: Shoes) {
        self.edit(|d| {
            if d.shoes == shoes {
                return;
            }
            d.changes.state = true;
            d.pending.clear();
            d.recent.clear();
            if let Shoes::Ready(exit) = &shoes
                && d.title.replace(exit.title.clone()).is_some_and(|was| was != exit.title)
            {
                d.found.clear();
            }
            d.shoes = shoes;
        });
    }

    /// Настройки записаны. Поиск выключен — найденное и пометки уходят.
    pub fn settings_changed(&self, enabled: bool) {
        self.edit(|d| {
            d.changes.state = true;
            if !enabled {
                d.found.clear();
                d.own_dns.clear();
                d.pending.clear();
                d.recent.clear();
            }
        });
    }

    /// Списки записаны: найденное и проверки, которых они касаются, больше не нужны.
    pub fn lists_changed(&self, data: &Data) {
        self.edit(|d| {
            d.changes = Changes { state: true, lists: true };
            let open = |domain: &Domain| data.added_over(domain).is_none() && !data.hides(domain);
            d.found.retain(|domain, _| open(domain));
            d.pending.retain(|domain, _| open(domain));
        });
    }

    pub fn set_routed(&self, routed: Routed) {
        self.lock().routed = routed;
    }

    /// B16: повод из наблюдения.
    pub fn suspect(&self, s: Suspect, data: &Data, now: u64) {
        self.edit(|d| {
            if !data.enabled || !matches!(d.shoes, Shoes::Ready(_)) || data.hides(&s.domain) {
                return;
            }
            if let Some(added) = data.added_over(&s.domain) {
                if !s.by_router && now.saturating_sub(added.at) > REMEMBERED {
                    d.own_dns(&s, now);
                }
                return;
            }
            // Список политик мог устареть: новому поводу его перечитает проверка.
            if !d.routed.has(&s) {
                d.again(&s, now);
            }
            if data.mode == Mode::Ask && d.found.contains_key(&s.domain) {
                return;
            }
            let at = Instant::now();
            if d.pending.contains_key(&s.domain) || d.recent.get(&s.domain).is_some_and(|until| *until > at) {
                return;
            }
            d.tickets += 1;
            let (ticket, domain) = (d.tickets, s.domain.clone());
            match self.jobs.try_send(Job { suspect: s, ticket }) {
                Ok(()) => drop(d.pending.insert(domain, ticket)),
                Err(_) => d.dropped += 1,
            }
        });
    }

    /// Следующая проверка и чем её делать; снятые пропускаются.
    pub async fn job(&self) -> (Job, Exit) {
        let mut queue = self.queue.lock().await;
        loop {
            // Отправитель живёт в самом `Desk`.
            let job = queue.recv().await.expect("очередь открыта");
            let d = self.lock();
            if let (true, Shoes::Ready(exit)) = (d.wants(&job), &d.shoes) {
                return (job, exit.clone());
            }
        }
    }

    /// Итог проверки. `true` — сайт найден и стоит в списке.
    pub fn settle(&self, job: &Job, verdict: Verdict, now: u64) -> bool {
        self.edit(|d| {
            if !d.wants(job) {
                return false;
            }
            let s = &job.suspect;
            d.pending.remove(&s.domain);
            let hold = if matches!(verdict, Verdict::Unclear | Verdict::Policy | Verdict::Ruled) { UNSETTLED } else { SETTLED };
            d.remember(s.domain.clone(), Instant::now() + hold);
            match verdict {
                Verdict::Found { address, exit_ms } => {
                    d.found(s, address, exit_ms, now);
                    return true;
                }
                // Раньше не открывался, теперь открывается: предлагать нечего.
                Verdict::Opens | Verdict::Ruled => d.changes.state |= d.found.remove(&s.domain).is_some(),
                // Выход мог не отвечать и сам: найденное раньше остаётся.
                Verdict::Dead | Verdict::Policy | Verdict::Unclear => {}
            }
            if verdict == Verdict::Ruled && !s.by_router {
                d.own_dns(s, now);
            }
            false
        })
    }
}

impl Inner {
    fn wants(&self, job: &Job) -> bool {
        self.pending.get(&job.suspect.domain) == Some(&job.ticket)
    }

    /// Ещё одна попытка открыть найденный сайт. Страница узнаёт о ней не чаще раза в минуту.
    fn again(&mut self, s: &Suspect, now: u64) {
        let Some(f) = self.found.get_mut(&s.domain) else { return };
        let new = !f.devices.contains(&s.device) && f.devices.len() < DEVICES_MAX;
        if new {
            f.devices.push(s.device);
        }
        self.changes.state |= new || now / 60 != f.last / 60;
        (f.cause, f.last, f.times) = (s.cause, now, f.times.saturating_add(1));
    }

    fn found(&mut self, s: &Suspect, address: IpAddr, exit_ms: u64, now: u64) {
        self.changes.state = true;
        if let Some(f) = self.found.get_mut(&s.domain) {
            (f.address, f.exit_ms) = (address, exit_ms);
            return;
        }
        if self.found.len() >= FOUND_MAX
            && let Some(oldest) = self.found.iter().min_by_key(|(_, f)| f.last).map(|(domain, _)| domain.clone())
        {
            self.found.remove(&oldest);
        }
        let f = Found { cause: s.cause, devices: vec![s.device], first: now, last: now, times: 1, address, exit_ms };
        self.found.insert(s.domain.clone(), f);
    }

    fn own_dns(&mut self, s: &Suspect, now: u64) {
        if self.own_dns.len() >= OWN_DNS_MAX
            && !self.own_dns.contains_key(&s.device)
            && let Some(oldest) = self.own_dns.iter().min_by_key(|(_, o)| o.at).map(|(mac, _)| *mac)
        {
            self.own_dns.remove(&oldest);
        }
        let was = self.own_dns.insert(s.device, OwnDns { domain: s.domain.clone(), at: now });
        self.changes.state |= was.is_none_or(|o| now / 60 != o.at / 60);
    }

    fn remember(&mut self, domain: Domain, until: Instant) {
        if self.recent.len() >= RECENT_MAX {
            let now = Instant::now();
            self.recent.retain(|_, until| *until > now);
        }
        if self.recent.len() >= RECENT_MAX
            && let Some(first) = self.recent.iter().min_by_key(|(_, until)| **until).map(|(domain, _)| domain.clone())
        {
            self.recent.remove(&first);
        }
        self.recent.insert(domain, until);
    }
}

#[cfg(test)]
mod tests;
