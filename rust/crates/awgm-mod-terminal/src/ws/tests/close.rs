//! Коды закрытия и ожидание ответного Close.

use super::*;

// Мутации: коды — по одному; `takeover` не читается; `exit` не шлётся → красный.
#[tokio::test]
async fn ws_close_codes_b25() {
    let (hub, pids, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    let mut a = s.open(A).await;
    assert_eq!(s.refused(B).await, BUSY);
    assert_eq!(s.refused(&format!("{B}&takeover=0")).await, BUSY);
    let mut b = s.open(&format!("{B}&takeover=1")).await;
    assert_eq!(a.code().await, TAKEN);
    let mut c = s.open(B).await;
    assert_eq!(b.code().await, TAKEN);
    assert_eq!((a.sid(), b.sid()), (c.sid(), c.sid()));
    let sid = c.sid();
    assert_eq!(s.close(&sid, "client-B", "x: y").await.0, 204);
    assert_eq!(c.code().await, CLOSED);
    assert!(dead(pids.only()));

    for (say, exit) in [("exit 0\n", json!({"t": "exit", "code": 0})), ("kill -9 $$\n", json!({"t": "exit", "signal": 9}))] {
        let mut d = s.open(A).await;
        d.until("R").await;
        d.say(say).await;
        assert_eq!(d.code().await, DONE);
        assert_eq!(d.texts[1..], [exit]);
    }

    let mut e = s.open(A).await;
    let (code, ()) = tokio::join!(e.code(), hub.shutdown());
    assert_eq!(code, STOPPING);
    assert_eq!(s.refused(A).await, STOPPING);

    assert_eq!(Srv::new(&Hub::spawn(Cfg::login(&[]))).refused(A).await, NO_LOGIN);
    let broken = Cfg { open: Box::new(|_| Err(Refuse::Spawn("нет памяти".into()))), idle: HOUR, hup: SEC };
    assert_eq!(Srv::new(&Hub::spawn(broken)).refused(A).await, NOT_STARTED);
}

// I1. Мутации: без срока; не ждать ответного Close; срок — только на запись → красный.
#[tokio::test(start_paused = true)]
async fn ws_waits_peer_close_bounded() {
    for answers in [false, true] {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let mut a = s.open(A).await;
        let _far = p.far();
        let sid = a.sid();
        let t = Instant::now();
        let gone = async {
            if answers {
                assert_eq!(a.code().await, CLOSED);
            }
            s.conns.drained(HOUR).await;
            t.elapsed()
        };
        let ((), took) = tokio::join!(p.hub.close(&sid, "client-A"), gone);
        let want = if answers { Duration::ZERO..SEC } else { PONG_BOUND..PONG_BOUND + SEC };
        assert!(want.contains(&took), "{answers} {took:?}");
    }
}

// Окно дочитывает хвост: срок ответа сдвигает только новое подтверждение отправленного. Мутации: срок
// не сдвигается; сдвигает любой кадр; `acked` не помнится; `sent` не сверяется; без `from` → красный.
#[tokio::test(start_paused = true)]
async fn ws_peer_close_wait_follows_acks_b25() {
    const FROM: u64 = 5000;
    let ack = |n: u64| Msg::text(format!(r#"{{"t":"ack","n":{n}}}"#));
    type Frame<'a> = &'a dyn Fn(u64) -> Msg;
    let frames: [(&str, Frame, u64); 5] = [
        // Последнее подтверждение — на 40-й секунде.
        ("новые", &|i| ack(FROM + 100 * i), 50),
        ("одно и то же", &|_| ack(FROM + 100), 18),
        ("не отправленное", &|i| ack(FROM + 1000 + i), 10),
        ("размер", &|_| Msg::text(r#"{"t":"resize","cols":80,"rows":24}"#), 10),
        ("ввод", &|_| Msg::binary("x"), 10),
    ];
    for (what, frame, want) in frames {
        for answers in [false, true] {
            let mut p = Pair::new();
            let s = Srv::new(&p.hub);
            let mut first = s.open(A).await;
            let mut far = p.far();
            far.write_all(&bytes(FROM as usize)).await.unwrap();
            while first.got.len() < FROM as usize {
                first.next().await.unwrap();
            }
            let sid = first.sid();
            let mut a = s.open(&format!("{A}&sid={sid}&have={FROM}")).await;
            assert_eq!(a.hello()["from"], FROM);
            far.write_all(&bytes(1000)).await.unwrap();
            while a.got.len() < 1000 {
                a.next().await.unwrap();
            }
            let t = Instant::now();
            a.text("{").await;
            let gone = async {
                s.conns.drained(HOUR).await;
                t.elapsed().as_secs()
            };
            let window = async {
                for i in 1..=5 {
                    sleep(8 * SEC).await;
                    // Соединения может уже не быть.
                    let _ = a.ws.send(frame(i)).await;
                }
                // Close ждал в канале: окно, дочитав хвост, отвечает.
                if answers {
                    assert_eq!(a.code().await, BAD_MESSAGE);
                }
            };
            let (took, ()) = tokio::join!(gone, window);
            assert_eq!(took, if answers { want.min(40) } else { want }, "{what}, {answers}");
        }
    }
}

// Читать соединение после ошибки нечего, а Close ещё не ушёл: окно не дочитало вывод. Мутация: конец
// чтения — конец ожидания → красный.
#[tokio::test(start_paused = true)]
async fn ws_close_written_after_read_failed() {
    let mut p = Pair::new();
    let mut a = Win::new(Srv::new(&p.hub).dial(1024), A).await;
    let mut far = p.far();
    far.write_all(&bytes(4000)).await.unwrap();
    sleep(SEC).await;
    a.ws.get_mut().write_all(&too_big()).await.unwrap();
    sleep(SEC).await;
    assert_eq!(a.code().await, TOO_BIG);
    assert_eq!(a.got, bytes(4000));
}

// Ответа на Close ещё нет, а сеанс уже свободен. Мутация: `Link` держится до ответного Close → красный.
#[tokio::test(start_paused = true)]
async fn ws_closing_link_frees_session() {
    let mut p = Pair::new();
    let s = Srv::new(&p.hub);
    let mut a = s.open(A).await;
    let _far = p.far();
    a.text("{").await;
    sleep(SEC).await;
    assert!(!busy(&s).await);
    assert_eq!(a.code().await, BAD_MESSAGE);
}

// Клиент закрыл сам: ответный Close пришёл, это обрыв, а не уход (B17). Мутации: Close клиента —
// `close` сеанса; сокет бросается без ответа → красный.
#[tokio::test(start_paused = true)]
async fn ws_peer_close_keeps_session() {
    let mut p = Pair::new();
    let s = Srv::new(&p.hub);
    let mut a = s.open(A).await;
    let _far = p.far();
    let t = Instant::now();
    a.ws.close(Some(Bye { code: 1001.into(), reason: "".into() })).await.unwrap();
    assert_eq!(a.code().await, 1001);
    s.conns.drained(HOUR).await;
    assert!(t.elapsed() < SEC);
    assert_eq!(s.open(B).await.sid(), a.sid());
    assert!(!dead(p.pids.only()));
}

// Программа вышла, а окно ещё читает хвост. Мутация: выход по ошибке `gone` → красный.
#[tokio::test]
async fn ws_exit_after_large_tail() {
    let d = TmpDir::new("ws-tail");
    let f = d.join("f");
    let mut said = from_child(&f);
    let (hub, pids, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    let mut a = Win::new(s.dial(1024), A).await;
    a.until("R\n").await;
    a.say(format!("head -c 204800 /dev/zero | tr '\\0' x; echo D >{}; exit 7\n", f.display())).await;
    assert_eq!(line(&mut said).await, "D");
    // Владелец ответит, когда программа подобрана и `gone` снят.
    while !dead(pids.only()) {
        hub.close("", "").await;
    }
    assert_eq!(a.code().await, DONE);
    assert_eq!(a.texts[1..], [json!({"t": "exit", "code": 7})]);
    assert!(a.got == format!("R\n{}", "x".repeat(204_800)).as_bytes());
}
