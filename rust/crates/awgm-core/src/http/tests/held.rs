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
