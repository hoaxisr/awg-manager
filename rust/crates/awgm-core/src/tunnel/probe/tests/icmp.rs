//! Способ `icmp` (B8). Сокет в тестах — `SOCK_DGRAM`; сырой через туннель проверяет только роутер.

use super::*;
use super::names::{NAME, dns, system};

const PING: CheckMethod = CheckMethod::Icmp;

// Мутация: не брать ответ ping → красный.
#[tokio::test]
async fn loopback_answers_with_latency() {
    let o = run(spec(PING, "127.0.0.1".into())).await;
    assert_eq!((o.ok, o.cause, o.error.as_str()), (true, None, ""));
    assert!(o.latency_ms.is_some_and(|ms| (1..1000).contains(&ms)), "{o:?}");
}

// Молчание цели — `no_link`. 192.0.2.1 через `lo` уходит и не возвращается. Мутация: успех без ответа → красный.
#[tokio::test(start_paused = true)]
async fn silence_is_no_link() {
    let o = run(spec(PING, "192.0.2.1".into())).await;
    assert_eq!((o.ok, o.cause, o.latency_ms, o.error.as_str()), (false, Some(CheckCause::NoLink), None, "нет ответа на ping"));
}

// Только в интерфейсе туннеля. Имя даёт системный резолвер: до ping интерфейс не спрашивает никто. Мутация:
// `iface: None` → красный.
#[tokio::test]
async fn ping_never_leaves_its_interface() {
    let p = NetProbe::new(system(&[Ipv4Addr::LOCALHOST.into()]));
    let o = p.run(ProbeSpec { iface: "awgm_no_such0".into(), ..spec(PING, NAME.into()) }).await;
    assert_eq!((o.ok, o.cause, o.error.as_str()), (false, Some(CheckCause::NoLink), "ping: интерфейс не поднят"));
}

// Имя — у серверов туннеля, системный резолвер не зовётся. Мутация: системный резолвер → красный.
#[tokio::test]
async fn name_asked_at_tunnel_dns() {
    let sys = system(&[]);
    let p = NetProbe { dns: sys.clone(), dns_port: dns(Duration::ZERO, 0).await };
    let o = p.run(ProbeSpec { dns: vec![Ipv4Addr::LOCALHOST.into()], ..spec(PING, NAME.into()) }).await;
    assert_eq!((o.ok, sys.calls()), (true, 0), "{o:?}");
}

// Имя не разрешилось — `no_link` с текстом резолвера.
#[tokio::test]
async fn unresolved_name_keeps_resolver_words() {
    let o = run(spec(PING, "nowhere.example.test".into())).await;
    assert_eq!((o.ok, o.cause), (false, Some(CheckCause::NoLink)), "{o:?}");
    assert!(!o.error.is_empty() && o.error != "нет ответа на ping", "{o:?}");
}
