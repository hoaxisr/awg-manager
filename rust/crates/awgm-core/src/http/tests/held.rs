use tokio::io::AsyncWriteExt;

use super::*;
use crate::conn::{Conns, Limits};
use crate::sys::accept::Acceptor;

// Мест ждущим — `HELD_MAX`; ушедший клиент своё отдаёт. Мутации: без предела; ожидание — в отдельной задаче,
// которую уход клиента не снимает → красный.
#[tokio::test]
async fn gate_held_events_are_bounded_and_freed() {
    let x = hx().await;
    let (app, gate) = x.gate();
    let l = Acceptor::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = l.local_addr().unwrap();
    // Предел соединений — не раньше предела мест.
    Conns::new(app.clone(), Limits { lan: 0, local: HELD_MAX + 1, per_addr: 0 }).accept(l);
    let held = &gate.0.held;
    let mut clients = Vec::new();
    for _ in 0..HELD_MAX {
        let mut c = tokio::net::TcpStream::connect(addr).await.unwrap();
        c.write_all(format!("GET /api/events HTTP/1.1\r\nhost: {addr}\r\n\r\n").as_bytes()).await.unwrap();
        clients.push(c);
    }
    let full = async {
        while held.available_permits() > 0 {
            tokio::task::yield_now().await;
        }
    };
    timeout(Duration::from_secs(60), full).await.expect("места не заняты");
    let more = timeout(Duration::from_secs(60), app.oneshot(lan("GET", "192.168.1.1", "/api/events", ""))).await.expect("ждёт сверх предела");
    assert_eq!(said(more.unwrap()).await, (503, "unavailable".to_owned()));
    drop(clients);
    let _all = timeout(Duration::from_secs(60), held.acquire_many(HELD_MAX as u32)).await.expect("места не вернулись");
}

// B31. Мутации: 503 до `open` (и `/api/auth/status`); пропуск без `admit`; правило `Host` — только после `open`; ждать и прочим
// ручкам или методам → красный.
#[tokio::test(start_paused = true)]
async fn gate_holds_events_until_open() {
    let x = hx().await;
    let (app, gate) = x.gate();
    let ask = |method, host, path, cookie: &str| app.clone().oneshot(lan(method, host, path, cookie));
    let at = "192.168.1.1";
    let mut inside = std::pin::pin!(ask("GET", at, "/api/events", &x.login()));
    let mut outside = std::pin::pin!(ask("GET", at, "/api/events", ""));
    assert!(timeout(HOUR, &mut inside).await.is_err());
    assert!(timeout(HOUR, &mut outside).await.is_err());
    let mut status = std::pin::pin!(ask("GET", at, "/api/auth/status", ""));
    assert!(timeout(HOUR, &mut status).await.is_err());
    for (method, host, path, want) in [
        ("GET", "evil.example", "/api/events", (403, "forbidden")),
        ("POST", at, "/api/events", (503, "unavailable")),
        ("GET", at, "/api/events/", (503, "unavailable")),
        ("GET", "evil.example", "/api/auth/status", (403, "forbidden")),
        ("POST", at, "/api/auth/status", (503, "unavailable")),
    ] {
        let r = timeout(HOUR, ask(method, host, path, "")).await.unwrap_or_else(|_| panic!("{method} {path} ждёт"));
        assert_eq!(said(r.unwrap()).await, (want.0, want.1.to_owned()), "{method} {host} {path}");
    }
    gate.open(x.app.clone(), x.access.auth.clone(), Modules::fixed(Vec::new()));
    assert_eq!(said(outside.await.unwrap()).await, (401, "auth_required".to_owned()));
    assert_eq!(status.await.unwrap().status(), 200);
    let (mut body, mut buf) = (inside.await.unwrap().into_body(), Vec::new());
    frame(&mut body, &mut buf).await;
    assert_eq!(frame(&mut body, &mut buf).await.0, "connected");
}
