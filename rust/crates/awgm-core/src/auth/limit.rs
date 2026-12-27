//! Ограничители попыток входа (B5, П6): по клиенту и по роутеру. Часов здесь нет: время — аргумент.

use std::collections::HashMap;
use std::mem::{Discriminant, discriminant};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use crate::ndms::facade::Lockout;

pub const CLIENT_FAILS: u32 = 5;
pub const IP_BLOCK: Duration = Duration::from_secs(30);
/// Запас к окну роутера: свои часы и его часы отметили отказ не одновременно.
pub const WINDOW_SLACK: Duration = Duration::from_secs(5);
/// Отказ клиента старше этого забыт.
const CLIENT_KEEP: Duration = Duration::from_secs(10 * 60);
/// Больше клиентов не помним: домашняя сеть /24 и прокси входят целиком, а адреса IPv6 без предела
/// заняли бы всю память.
const CLIENTS_MAX: usize = 256;
/// Отметки держим не меньше этого, даже если окно роутера короче (обычно 3 минуты): его могут
/// увеличить.
const STAMP_KEEP: u64 = 10 * 60 + WINDOW_SLACK.as_secs();
/// Больше отметок не храним: без политики их число не ограничено, а в файл они пишутся целиком на
/// каждый отказ. Счёт это не портит: порог выше `STAMPS_MAX + 1` считается им самим, поэтому полный
/// набор свежих отметок уже закрывает вход, а если часть его вышла из окна, вытесненные вышли раньше.
const STAMPS_MAX: usize = 64;

/// Концы соединения.
#[derive(Debug, Clone, Copy)]
pub struct Peer {
    pub remote: SocketAddr,
    pub local: SocketAddr,
}

impl Peer {
    /// Соединение с самого роутера — его прокси, KeenDNS (П2). Запись, ведущая на адрес роутера,
    /// с него же и приходит, а не с loopback.
    pub fn proxied(&self) -> bool {
        let remote = self.remote.ip().to_canonical();
        remote.is_loopback() || remote == self.local.ip().to_canonical()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClientKey {
    /// Все, кто пришёл через прокси роутера: своих адресов у них здесь нет.
    Proxy,
    Ip(IpAddr),
}

impl ClientKey {
    pub fn of(peer: &Peer) -> ClientKey {
        if peer.proxied() { ClientKey::Proxy } else { ClientKey::Ip(peer.remote.ip().to_canonical()) }
    }
}

/// Место попытки в полёте: занято, пока жив клон. Уроненная попытка освобождает его сама.
type Slot = Arc<()>;

fn in_flight(slot: &Slot) -> usize {
    Arc::strong_count(slot) - 1
}

#[derive(Default)]
struct Client {
    fails: u32,
    flight: Slot,
    blocked_until: Option<Instant>,
    last_fail: Option<Instant>,
}

/// Отказы по клиентам: пятый подряд закрывает вход на `IP_BLOCK`.
#[derive(Default)]
pub struct Clients(HashMap<ClientKey, Client>);

#[derive(Debug)]
pub struct Attempt {
    key: ClientKey,
    _flight: Slot,
}

impl Clients {
    /// `Err` — сколько ждать. Попытки в полёте считаются отказами: иначе залп прошёл бы предел
    /// раньше, чем записан первый отказ.
    pub fn begin(&mut self, k: ClientKey, now: Instant) -> Result<Attempt, Duration> {
        // Заблокированные сюда не попадают: блок короче `CLIENT_KEEP` и начат последним отказом.
        self.0.retain(|_, c| in_flight(&c.flight) > 0 || c.last_fail.is_some_and(|t| now - t <= CLIENT_KEEP));
        if self.0.len() >= CLIENTS_MAX && !self.0.contains_key(&k) {
            let oldest = self.0.iter().filter(|(_, c)| in_flight(&c.flight) == 0).min_by_key(|(_, c)| c.last_fail).map(|(k, _)| *k);
            // Все заняты попытками в полёте — отказ, как при своих пяти.
            self.0.remove(&oldest.ok_or(IP_BLOCK)?);
        }
        let c = self.0.entry(k).or_default();
        if let Some(until) = c.blocked_until {
            if now < until {
                return Err(until - now);
            }
            // Блок отбыт, но не прощён: следующий отказ ставит его снова.
            c.blocked_until = None;
            c.fails = CLIENT_FAILS - 1;
        }
        if c.fails as usize + in_flight(&c.flight) >= CLIENT_FAILS as usize {
            return Err(IP_BLOCK);
        }
        Ok(Attempt { key: k, _flight: c.flight.clone() })
    }

    /// `true` — этим отказом клиент закрыт на `IP_BLOCK`: один раз на блок, в него отказы не приходят.
    pub fn failed(&mut self, a: Attempt, now: Instant) -> bool {
        let c = self.0.entry(a.key).or_default();
        c.fails += 1;
        c.last_fail = Some(now);
        let closed = c.fails >= CLIENT_FAILS;
        if closed {
            c.blocked_until = Some(now + IP_BLOCK);
        }
        closed
    }

    pub fn succeeded(&mut self, a: Attempt) {
        self.0.entry(a.key).or_default().fails = 0;
    }
}

/// Отказ, который засчитал роутер.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    /// Секунды `CLOCK_BOOTTIME`.
    pub at: u64,
    pub proxy: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RouterDenied {
    Wait(Duration),
    /// Доля равна нулю: любой отказ мог бы стать баном.
    NoBudget,
}

/// Отказы роутера, общие на панель: он видит один адрес — свой — и банит его на всех. Успех отметок
/// не снимает: роутер свои не снимает.
pub struct RouterFails {
    stamps: Vec<Stamp>,
    lan: Slot,
    proxy: Slot,
    /// О каком отказе доли журнал уже знает, `[сеть, прокси]`; открылась — снова ни о каком.
    told: [Option<Discriminant<RouterDenied>>; 2],
}

#[derive(Debug)]
pub struct RouterAttempt {
    proxy: bool,
    _flight: Slot,
}

/// Доли предела, на один отказ меньшего порога роутера: локальная сеть и прокси. Не занимают друг у
/// друга, чтобы подбор снаружи не закрыл вход дома (Р2). Выключенная политика (`u32::MAX`) даёт доли,
/// которых не набрать.
pub fn shares(threshold: u32) -> (u32, u32) {
    let budget = threshold.saturating_sub(1);
    (budget - budget / 2, budget / 2)
}

/// Через сколько секунд освободится место: `left` — остатки отметок в окне. `None` — место есть.
fn wait(mut left: Vec<u64>, in_flight: usize, limit: u32) -> Option<u64> {
    let extra = (left.len() + in_flight + 1).saturating_sub(limit as usize);
    if extra == 0 {
        return None;
    }
    // Без сортировки: отметок не больше `STAMPS_MAX`, а сортировка std — килобайты кода.
    let mut nth = None;
    for _ in 0..extra {
        let Some(i) = (0..left.len()).min_by_key(|&i| left[i]) else { break };
        nth = Some(left.swap_remove(i));
    }
    // Отметок нет — место держат попытки в полёте, они кончатся сами.
    Some(nth.unwrap_or(1))
}

/// Сколько секунд роутер помнит отказ, с запасом.
fn window(policy: &Lockout) -> u64 {
    policy.window.saturating_add(WINDOW_SLACK).as_secs()
}

impl RouterFails {
    pub fn restore(mut stamps: Vec<Stamp>, now: u64) -> RouterFails {
        stamps.retain(|s| now.checked_sub(s.at).is_some_and(|age| age < STAMP_KEEP));
        RouterFails { stamps, lan: Slot::default(), proxy: Slot::default(), told: [None; 2] }
    }

    pub fn begin(&mut self, k: ClientKey, policy: &Lockout, now: u64) -> Result<RouterAttempt, RouterDenied> {
        let proxy = k == ClientKey::Proxy;
        self.stamps.retain(|s| now.saturating_sub(s.at) < window(policy).max(STAMP_KEEP));
        self.admits(proxy, policy, now, [in_flight(&self.lan), in_flight(&self.proxy)])?;
        self.told[usize::from(proxy)] = None;
        Ok(RouterAttempt { proxy, _flight: if proxy { &self.proxy } else { &self.lan }.clone() })
    }

    /// Доля закрыта, и журнал об этом ещё не знает. Попытки в полёте её не закрывают: они кончатся сами.
    pub fn closed(&mut self, k: ClientKey, policy: &Lockout, now: u64) -> Option<RouterDenied> {
        let proxy = k == ClientKey::Proxy;
        let why = self.admits(proxy, policy, now, [0, 0]).err()?;
        let told = self.told[usize::from(proxy)].replace(discriminant(&why));
        (told != Some(discriminant(&why))).then_some(why)
    }

    /// `flying` — попытки в полёте, `[сеть, прокси]`.
    fn admits(&self, proxy: bool, policy: &Lockout, now: u64, flying: [usize; 2]) -> Result<(), RouterDenied> {
        let threshold = if policy.threshold == u32::MAX { u32::MAX } else { policy.threshold.min(STAMPS_MAX as u32 + 1) };
        let (lan_share, proxy_share) = shares(threshold);
        let share = if proxy { proxy_share } else { lan_share };
        if share == 0 {
            return Err(RouterDenied::NoBudget);
        }
        // Сколько каждой отметке осталось в окне.
        let left = |s: &Stamp| window(policy).checked_sub(now.saturating_sub(s.at)).filter(|left| *left > 0);
        let own = wait(self.stamps.iter().filter(|s| s.proxy == proxy).filter_map(left).collect(), flying[usize::from(proxy)], share);
        // Пока политика та же, доли сами держат сумму. После снижения порога или роста окна в чужой
        // доле отметок бывает больше, чем ей положено, — а роутер считает все вместе.
        let all = wait(self.stamps.iter().filter_map(left).collect(), flying[0] + flying[1], lan_share + proxy_share);
        own.max(all).map_or(Ok(()), |secs| Err(RouterDenied::Wait(Duration::from_secs(secs))))
    }

    /// `now` — когда пришёл отказ, а не когда начата попытка: роутер засчитал его не позже, и отметка
    /// не выйдет из счёта раньше, чем у него.
    pub fn failed(&mut self, a: RouterAttempt, now: u64) {
        self.stamps.push(Stamp { at: now, proxy: a.proxy });
        self.stamps.drain(..self.stamps.len().saturating_sub(STAMPS_MAX));
    }

    /// Роутер отказа не засчитал: успех или до проверки не дошло.
    pub fn released(&mut self, a: RouterAttempt) {
        drop(a);
    }

    pub fn stamps(&self) -> &[Stamp] {
        &self.stamps
    }
}

#[cfg(test)]
mod tests;
