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
mod tests {
    use super::*;

    const LAN: ClientKey = ClientKey::Ip(IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 0, 5)));
    const LAN2: ClientKey = ClientKey::Ip(IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 0, 6)));

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Клиент, набравший пять отказов в `now`.
    fn blocked(k: ClientKey, now: Instant) -> Clients {
        let mut c = Clients::default();
        for _ in 0..5 {
            let a = c.begin(k, now).unwrap();
            c.failed(a, now);
        }
        c
    }

    #[test]
    fn clients_fifth_failure_blocks_30s() {
        let t = Instant::now();
        let mut c = blocked(LAN, t);
        assert_eq!(c.begin(LAN, t).unwrap_err(), secs(30));
        assert_eq!(c.begin(LAN, t + Duration::from_millis(29_900)).unwrap_err(), Duration::from_millis(100));
        assert!(c.begin(LAN, t + secs(30)).is_ok());
    }

    #[test]
    fn clients_after_block_one_failure_reblocks() {
        let t = Instant::now();
        let mut c = blocked(LAN, t);
        let t = t + secs(30);
        let a = c.begin(LAN, t).unwrap();
        c.failed(a, t);
        assert_eq!(c.begin(LAN, t).unwrap_err(), secs(30));
        assert!(c.begin(LAN, t + secs(30)).is_ok());
    }

    #[test]
    fn clients_parallel_burst_capped() {
        let t = Instant::now();
        let mut c = Clients::default();
        let burst: Vec<_> = (0..20).map(|_| c.begin(LAN, t)).collect();
        assert_eq!(burst.iter().filter(|a| a.is_ok()).count(), 5);
    }

    #[test]
    fn clients_attempt_drop_releases_flight() {
        let t = Instant::now();
        let mut c = Clients::default();
        // Больше предела: ни места, ни отказа после уроненной попытки не остаётся.
        for _ in 0..20 {
            drop(c.begin(LAN, t).unwrap());
        }
        let burst: Vec<_> = (0..20).map(|_| c.begin(LAN, t)).collect();
        assert_eq!(burst.iter().filter(|a| a.is_ok()).count(), 5);
    }

    #[test]
    fn clients_success_resets() {
        let t = Instant::now();
        let mut c = Clients::default();
        for _ in 0..4 {
            let a = c.begin(LAN, t).unwrap();
            c.failed(a, t);
        }
        let a = c.begin(LAN, t).unwrap();
        c.succeeded(a);
        for _ in 0..4 {
            let a = c.begin(LAN, t).unwrap();
            c.failed(a, t);
        }
        assert!(c.begin(LAN, t).is_ok());
    }

    #[test]
    fn clients_keys_independent() {
        let t = Instant::now();
        let mut c = blocked(LAN, t);
        assert!(c.begin(LAN, t).is_err());
        assert!(c.begin(LAN2, t).is_ok());
        assert!(c.begin(ClientKey::Proxy, t).is_ok());
    }

    #[test]
    fn clients_key_of_router_itself_is_proxy() {
        let of = |remote: &str, local: &str| ClientKey::of(&Peer { remote: SocketAddr::new(remote.parse().unwrap(), 40000), local: SocketAddr::new(local.parse().unwrap(), 2222) });
        for remote in ["127.0.0.1", "127.9.9.9", "::1", "::ffff:127.0.0.1", "192.168.0.1", "::ffff:192.168.0.1"] {
            assert_eq!(of(remote, "192.168.0.1"), ClientKey::Proxy, "{remote}");
        }
        assert_eq!(of("192.168.0.1", "::ffff:192.168.0.1"), ClientKey::Proxy);
        assert_eq!(of("192.168.0.5", "192.168.0.1"), LAN);
        assert_eq!(of("::ffff:192.168.0.5", "::ffff:192.168.0.1"), LAN);
    }

    #[test]
    fn clients_stale_entries_dropped_on_touch() {
        let t = Instant::now();
        let mut c = Clients::default();
        for i in 0..200u32 {
            let k = ClientKey::Ip(IpAddr::V4((0x0a00_0000 + i).into()));
            let a = c.begin(k, t).unwrap();
            c.failed(a, t);
        }
        let _a = c.begin(LAN, t + secs(9 * 60)).unwrap();
        assert_eq!(c.0.len(), 201);
        // Последней — попытка в полёте: её запись отказов не несёт, но остаётся.
        let _b = c.begin(LAN, t + secs(11 * 60)).unwrap();
        assert_eq!(c.0.keys().collect::<Vec<_>>(), [&LAN]);
    }

    #[test]
    fn clients_map_is_bounded() {
        let ip = |i: u32| ClientKey::Ip(IpAddr::V4((0x0a00_0000 + i).into()));
        let t = Instant::now();
        let mut c = Clients::default();
        // Старейшая — у `ip(0)`, но её попытка в полёте; следующая по возрасту — `ip(1)`.
        for i in 0..CLIENTS_MAX as u32 {
            let a = c.begin(ip(i), t).unwrap();
            c.failed(a, t + Duration::from_millis(i.into()));
        }
        let t = t + secs(1);
        let _a = c.begin(ip(0), t).unwrap();
        // Знакомому клиенту вытеснять некого.
        drop(c.begin(ip(2), t).unwrap());
        assert!(c.0.contains_key(&ip(1)));
        for i in 0..1000 {
            let a = c.begin(ip(5000 + i), t).unwrap();
            c.failed(a, t);
            assert_eq!(c.0.len(), CLIENTS_MAX);
            assert!(c.0.contains_key(&ip(0)));
            assert!(!c.0.contains_key(&ip(1)));
            assert_eq!(c.0.contains_key(&ip(2)), i == 0);
        }

        // Все в полёте: новому отказ, начатые целы.
        let mut c = Clients::default();
        let all: Vec<_> = (0..CLIENTS_MAX as u32).map(|i| c.begin(ip(i), t).unwrap()).collect();
        assert_eq!(c.begin(ip(5000), t).unwrap_err(), IP_BLOCK);
        assert!(c.begin(ip(0), t).is_ok());
        drop(all);
        assert!(c.begin(ip(5000), t).is_ok());
    }

    /// Политика стенда: порог за три минуты.
    fn policy(threshold: u32) -> Lockout {
        Lockout { threshold, window: secs(180) }
    }

    fn fails() -> RouterFails {
        RouterFails::restore(vec![], 0)
    }

    fn fail(r: &mut RouterFails, k: ClientKey, p: &Lockout, now: u64) {
        let a = r.begin(k, p, now).unwrap();
        r.failed(a, now);
    }

    #[test]
    fn router_shares_table() {
        for (threshold, want) in [(5, (2, 2)), (4, (2, 1)), (3, (1, 1)), (2, (1, 0)), (1, (0, 0))] {
            assert_eq!(shares(threshold), want, "{threshold}");
        }
        for threshold in (1..100).chain([u32::MAX]) {
            let (lan, proxy) = shares(threshold);
            assert!(lan + proxy < threshold, "{threshold}");
        }
        // Политика выключена — предела нет.
        let mut r = fails();
        for k in [LAN, ClientKey::Proxy] {
            for _ in 0..1000 {
                fail(&mut r, k, &policy(u32::MAX), 1000);
            }
        }
    }

    #[test]
    fn router_fails_shares_do_not_borrow() {
        let (mut r, p) = (fails(), policy(5));
        fail(&mut r, ClientKey::Proxy, &p, 1000);
        fail(&mut r, ClientKey::Proxy, &p, 1010);
        assert_eq!(r.begin(ClientKey::Proxy, &p, 1020).unwrap_err(), RouterDenied::Wait(secs(165)));
        fail(&mut r, LAN, &p, 1020);
        fail(&mut r, LAN2, &p, 1020);
        assert_eq!(r.begin(LAN, &p, 1030).unwrap_err(), RouterDenied::Wait(secs(175)));

        // Подбор с обеих сторон каждую секунду: в любом окне отметок меньше порога роутера.
        let mut at: Vec<u64> = r.stamps().iter().map(|s| s.at).collect();
        for now in 1031..3000 {
            for k in [ClientKey::Proxy, LAN] {
                if let Ok(a) = r.begin(k, &p, now) {
                    r.failed(a, now);
                    at.push(now);
                }
            }
        }
        assert!(at.len() > 30, "{at:?}");
        for w in at.windows(5) {
            assert!(w[4] - w[0] >= 185, "{w:?}");
        }
    }

    // Порог роутера снижен: локальная сеть уже набрала больше новой доли — сумма всё равно ниже порога.
    #[test]
    fn router_fails_total_holds_after_threshold_lowered() {
        let mut r = fails();
        for now in [1000, 1010, 1020, 1030] {
            fail(&mut r, LAN, &policy(10), now);
        }
        let p = policy(5);
        assert_eq!(r.begin(ClientKey::Proxy, &p, 1040).unwrap_err(), RouterDenied::Wait(secs(145)));
        // Своей доле ждать дольше: из неё должны выйти три.
        assert_eq!(r.begin(LAN, &p, 1040).unwrap_err(), RouterDenied::Wait(secs(165)));
        let _a = r.begin(ClientKey::Proxy, &p, 1185).unwrap();
        assert_eq!(r.begin(ClientKey::Proxy, &p, 1185).unwrap_err(), RouterDenied::Wait(secs(10)));
        assert_eq!(r.begin(LAN, &p, 1204).unwrap_err(), RouterDenied::Wait(secs(1)));
        drop(r.begin(LAN, &p, 1205).unwrap());

        // То же с попытками в полёте.
        let mut r = fails();
        let _lan: Vec<_> = (0..4).map(|_| r.begin(LAN, &policy(10), 1000).unwrap()).collect();
        assert_eq!(r.begin(ClientKey::Proxy, &p, 1000).unwrap_err(), RouterDenied::Wait(secs(1)));
    }

    #[test]
    fn router_fails_total_holds_after_window_grown() {
        let (mut r, p) = (fails(), policy(5));
        for now in [1000, 1010, 1200, 1210] {
            fail(&mut r, LAN, &p, now);
        }
        let wide = Lockout { threshold: 5, window: secs(600) };
        assert_eq!(r.begin(ClientKey::Proxy, &wide, 1220).unwrap_err(), RouterDenied::Wait(secs(385)));
        assert!(r.begin(ClientKey::Proxy, &p, 1220).is_ok());
    }

    // Политика та же — общий предел не срабатывает раньше долей: каждая набирается целиком при полной чужой.
    #[test]
    fn router_fails_total_never_cuts_shares() {
        for threshold in 2..=100 {
            let p = policy(threshold);
            let (lan, proxy) = shares(threshold.min(STAMPS_MAX as u32 + 1));
            for order in [[(LAN, lan), (ClientKey::Proxy, proxy)], [(ClientKey::Proxy, proxy), (LAN, lan)]] {
                let (mut marks, mut flying, mut held) = (fails(), fails(), vec![]);
                for (k, share) in order {
                    for _ in 0..share {
                        fail(&mut marks, k, &p, 1000);
                        held.push(flying.begin(k, &p, 1000).unwrap());
                    }
                }
                for k in [LAN, ClientKey::Proxy] {
                    assert!(marks.begin(k, &p, 1000).is_err() && flying.begin(k, &p, 1000).is_err(), "{threshold}");
                }
            }
        }
    }

    // Без политики отметок не больше предела; включили — сохранённых хватает закрыть вход при любом пороге.
    #[test]
    fn router_fails_stamps_are_bounded() {
        let mut r = fails();
        fail(&mut r, LAN, &policy(u32::MAX), 1000);
        for now in 1001..1201 {
            fail(&mut r, ClientKey::Proxy, &policy(u32::MAX), now);
        }
        assert_eq!(r.stamps().len(), STAMPS_MAX);
        assert_eq!(r.stamps().last(), Some(&Stamp { at: 1200, proxy: true }));
        for threshold in [3, 5, 20, 65, 66, 1000, u32::MAX - 1] {
            assert!(matches!(r.begin(LAN, &policy(threshold), 1200), Err(RouterDenied::Wait(_))), "{threshold}");
        }
        assert!(r.begin(LAN, &policy(u32::MAX), 1200).is_ok());
    }

    #[test]
    fn router_fails_zero_share_is_no_budget() {
        let (mut r, p) = (fails(), policy(2));
        assert_eq!(r.begin(ClientKey::Proxy, &p, 1000).unwrap_err(), RouterDenied::NoBudget);
        fail(&mut r, LAN, &p, 1000);
        assert_eq!(r.begin(LAN, &p, 1000).unwrap_err(), RouterDenied::Wait(secs(185)));
        for k in [ClientKey::Proxy, LAN] {
            assert_eq!(fails().begin(k, &policy(1), 1000).unwrap_err(), RouterDenied::NoBudget);
        }
    }

    #[test]
    fn router_fails_window_slides_with_slack() {
        let (mut r, p) = (fails(), policy(3));
        fail(&mut r, LAN, &p, 1000);
        assert_eq!(r.begin(LAN, &p, 1180).unwrap_err(), RouterDenied::Wait(secs(5)));
        assert_eq!(r.begin(LAN, &p, 1184).unwrap_err(), RouterDenied::Wait(secs(1)));
        assert!(r.begin(LAN, &p, 1185).is_ok());
        // Окно роутера увеличили: отметка, вышедшая из прежнего, снова в счёте.
        let wide = Lockout { threshold: 3, window: secs(600) };
        assert_eq!(r.begin(LAN, &wide, 1185).unwrap_err(), RouterDenied::Wait(secs(420)));
        assert!(r.begin(LAN, &wide, 1605).is_ok());
        assert!(r.stamps().is_empty());

        // Окно роутера длиннее `STAMP_KEEP`.
        let (mut r, long) = (fails(), Lockout { threshold: 3, window: secs(900) });
        fail(&mut r, LAN, &long, 1000);
        assert_eq!(r.begin(LAN, &long, 1700).unwrap_err(), RouterDenied::Wait(secs(205)));

        // Ответ шёл 8 с: окно — от ответа.
        let mut r = fails();
        let a = r.begin(LAN, &p, 1000).unwrap();
        r.failed(a, 1008);
        assert_eq!(r.begin(LAN, &p, 1185).unwrap_err(), RouterDenied::Wait(secs(8)));
    }

    #[test]
    fn router_fails_inflight_counts() {
        let (mut r, p) = (fails(), policy(5));
        fail(&mut r, LAN, &p, 1000);
        let a = r.begin(LAN, &p, 1010).unwrap();
        assert_eq!(r.begin(LAN, &p, 1010).unwrap_err(), RouterDenied::Wait(secs(175)));
        r.released(a);
        assert!(r.begin(LAN, &p, 1010).is_ok());

        // Вся доля в полёте, отметок нет.
        let mut r = fails();
        let _two = [r.begin(LAN, &p, 1000).unwrap(), r.begin(LAN2, &p, 1000).unwrap()];
        assert_eq!(r.begin(LAN, &p, 1000).unwrap_err(), RouterDenied::Wait(secs(1)));
        assert!(r.begin(ClientKey::Proxy, &p, 1000).is_ok());
    }

    #[test]
    fn router_fails_success_keeps_stamps() {
        let (mut r, p) = (fails(), policy(5));
        fail(&mut r, LAN, &p, 1000);
        let a = r.begin(LAN, &p, 1000).unwrap();
        r.released(a);
        assert_eq!(r.stamps(), [Stamp { at: 1000, proxy: false }]);
        fail(&mut r, LAN, &p, 1000);
        assert_eq!(r.begin(LAN, &p, 1000).unwrap_err(), RouterDenied::Wait(secs(185)));
    }

    #[test]
    fn router_fails_restore_drops_future_and_stale() {
        let now = 5000;
        let stamp = |at| Stamp { at, proxy: true };
        let mut r = RouterFails::restore(vec![stamp(now + 100), stamp(now - 10), stamp(now - 1000)], now);
        assert_eq!(r.stamps(), [stamp(now - 10)]);
        // Уцелевшая — в счёте своей доли.
        assert_eq!(r.begin(ClientKey::Proxy, &policy(3), now).unwrap_err(), RouterDenied::Wait(secs(175)));
        assert!(r.begin(LAN, &policy(3), now).is_ok());
    }
}
