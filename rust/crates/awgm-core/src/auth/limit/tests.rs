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
