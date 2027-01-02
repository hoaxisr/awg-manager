//! Имя проверки: DNS туннеля и адрес.

use super::*;

pub(super) const NAME: &str = "probe.example.test";

/// Системный резолвер, знающий только [`NAME`].
pub(super) fn system(ips: &[IpAddr]) -> Arc<FakeResolve> {
    Arc::new(FakeResolve { answers: [(NAME.to_owned(), Ok(ips.to_vec()))].into(), ..FakeResolve::default() })
}

/// `serve` под именем [`NAME`].
pub(super) async fn named() -> String {
    serve(resp("204 No Content", "", "")).await.replace("127.0.0.1", NAME)
}

/// DNS на loopback: каждый ответ — через `pause`, `rcode` 0 — с адресом 127.0.0.1.
pub(super) async fn dns(pause: Duration, rcode: u16) -> u16 {
    dns_at("127.0.0.1:0".parse().unwrap(), pause, rcode, None, LOOPBACK).await
}

const LOOPBACK: &[IpAddr] = &[IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V6(Ipv6Addr::LOCALHOST)];

/// То же на заданном адресе и с адресами `ips`; на запросы типа `mute` — молчание.
async fn dns_at(at: SocketAddr, pause: Duration, rcode: u16, mute: Option<u8>, ips: &'static [IpAddr]) -> u16 {
    let udp = UdpSocket::bind(at).await.unwrap();
    let port = udp.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut buf = [0; 512];
        loop {
            let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
            // Тип — предпоследнее поле вопроса.
            if mute == Some(buf[n - 3]) {
                continue;
            }
            tokio::time::sleep(pause).await;
            udp.send_to(&build_dns_reply(&buf[..n], rcode, false, ips), peer).await.unwrap();
        }
    });
    port
}

// B7. Мутация: счёт от начала пробы → красный.
#[tokio::test(start_paused = true)]
async fn latency_excludes_dns() {
    let dns_port = dns(Duration::from_millis(400), 0).await;
    let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port };
    let t = Instant::now();
    let o = p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..spec(CheckMethod::Http, named().await) }).await;
    assert!(o.ok && t.elapsed() >= Duration::from_millis(400), "{o:?}");
    assert!(o.latency_ms.is_some_and(|ms| ms < 100), "{o:?}");
}

// Потеря ответа AAAA пробу не держит, а потеря A ведёт ко второму серверу. Мутация: спрашивать и AAAA → красный.
#[tokio::test(start_paused = true)]
async fn only_ipv4_is_asked() {
    let (a, aaaa) = (1, 28);
    let port = dns_at("127.0.0.1:0".parse().unwrap(), Duration::ZERO, 0, Some(aaaa), LOOPBACK).await;
    dns_at((Ipv4Addr::new(127, 0, 0, 2), port).into(), Duration::ZERO, 0, Some(a), LOOPBACK).await;
    let mut got = vec![];
    for first in [1, 2] {
        let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: port };
        let servers = [first, 1].map(|n| Ipv4Addr::new(127, 0, 0, n).into()).to_vec();
        let s = ProbeSpec { dns: servers, ..spec(CheckMethod::Http, named().await) };
        let t = Instant::now();
        let o = p.run(s).await;
        got.push((o.ok, t.elapsed().as_secs(), o.error));
    }
    assert_eq!(got, [(true, 0, String::new()), (true, 5, String::new())]);
}

// B1, B9: имя — у серверов туннеля; их нет — системный резолвер, из ответа только IPv4. Отказ серверов
// туннеля к системному не ведёт. Мутации: не звать резолвер; звать его и при отказе; не отсеивать IPv6.
#[tokio::test]
async fn names_asked_at_tunnel_dns_else_system() {
    let sys = system(&[Ipv6Addr::LOCALHOST.into(), Ipv4Addr::LOCALHOST.into()]);
    let p = NetProbe { dns: sys.clone(), dns_port: dns(Duration::ZERO, 2).await };
    let o = p.run(spec(CheckMethod::Http, named().await)).await;
    assert_eq!((o.ok, sys.calls()), (true, 1), "{o:?}");
    let o = p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..spec(CheckMethod::Http, named().await) }).await;
    assert_eq!((o.ok, o.cause, sys.calls()), (false, Some(CheckCause::NoLink), 1), "{o:?}");
    let v6 = NetProbe::new(system(&[Ipv6Addr::LOCALHOST.into()]));
    let o = v6.run(spec(CheckMethod::Http, named().await)).await;
    assert_eq!(o.error, format!("{NAME}: нет адресов IPv4"));
}

// Имя только с IPv6 и имя, которого нет, — разные причины. Мутация: пустой ответ на `A` — «не найдено» → красный.
#[tokio::test(start_paused = true)]
async fn name_without_ipv4_is_not_missing() {
    let mut got = vec![];
    for rcode in [0, 3] {
        let port = dns_at("127.0.0.1:0".parse().unwrap(), Duration::ZERO, rcode, None, &LOOPBACK[1..]).await;
        let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: port };
        let s = spec(CheckMethod::Http, format!("http://{NAME}/"));
        got.push(p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..s }).await.error);
    }
    assert_eq!(got, [format!("{NAME}: нет адресов IPv4"), format!("{NAME}: домен не найден")]);
}

// B7а: серверы имён туннеля способу `warp` не указ. Мутация: взять их → красный.
#[tokio::test(start_paused = true)]
async fn warp_asks_its_own_dns() {
    let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: dns(Duration::ZERO, 0).await };
    let o = p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..spec(CheckMethod::Warp, named().await) }).await;
    // 1.1.1.1 из `lo` не ответит, и страница не запрошена.
    assert_eq!((o.ok, o.latency_ms), (false, None), "{o:?}");
    assert_ne!(o.error, UNRECOGNIZED);
}

// F749.
#[test]
fn effective_target_table() {
    const COMMON: &str = "http://common/";
    for (target, want) in [
        ("", COMMON),
        (" ", COMMON),
        ("8.8.8.8", COMMON),
        ("2001:db8::1", COMMON),
        ("example.com/x", "http://example.com/x"),
        ("8.8.8.8:80/x", "http://8.8.8.8:80/x"),
        ("http://a/b", "http://a/b"),
    ] {
        let s = CheckSettings { target: target.into(), ..CheckSettings::default() };
        assert_eq!(effective_target(&s, COMMON), want, "{target:?}");
        assert_eq!(effective_target(&CheckSettings { method: CheckMethod::Warp, ..s }, COMMON), TRACE_URL);
    }
    // B8: у ping голый IP — сама цель, пустая — узел общего адреса.
    for (target, want) in [("", "common"), (" ", "common"), ("8.8.8.8", "8.8.8.8"), ("example.com", "example.com")] {
        let s = CheckSettings { method: CheckMethod::Icmp, target: target.into(), ..CheckSettings::default() };
        assert_eq!(effective_target(&s, COMMON), want, "{target:?}");
    }
}
