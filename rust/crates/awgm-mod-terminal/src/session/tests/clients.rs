use super::*;

// Мутации: прежнему — ничего; тот же `client` — `Busy` → красный.
#[tokio::test]
async fn session_same_client_takes_over_p5() {
    let (hub, pids, _k) = sh(EVAL);
    let mut a = Win::new(&hub, by("A")).await;
    let mut b = Win::new(&hub, by("A")).await;
    assert_eq!(within("gone", &mut a.link.gone).await, Ok(Gone::TakenOver));
    b.until("R").await;
    b.say("echo $$\n");
    b.until(&format!("{}\n", pids.only())).await;
}

// Мутации: `hangup` при перехвате; `takeover` не спрашивать → красный.
#[tokio::test]
async fn session_other_client_busy_then_takeover_b29() {
    let (hub, pids, _k) = sh(EVAL);
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R").await;
    assert_eq!(hub.attach(by("B")).await.err(), Some(Refuse::Busy));
    a.say("echo цел\n");
    a.until("цел").await;
    let mut b = Win::new(&hub, take("B")).await;
    assert_eq!(b.sid(), a.sid());
    assert_eq!(within("gone", &mut a.link.gone).await, Ok(Gone::TakenOver));
    b.say("echo $$\n");
    b.until(&format!("{}\n", pids.only())).await;
}

// Обрыв и подключение подряд, владелец между ними не работал; повторы — `select` выбирает
// случайно. Мутация: при подключении обрыв не замечать → `Busy`, красный.
#[tokio::test]
async fn session_dropped_link_is_not_busy() {
    let (hub, _p, _k) = sh(EVAL);
    for i in 0..50 {
        let link = hub.attach(by(&i.to_string())).await;
        assert!(link.is_ok(), "{i} {:?}", link.err());
    }
}

// Мутации: `acked` без `max`; `ack` больше отправленного принят; соединение без сверки номера
// (подтверждение, ввод, обрыв) → красный.
#[tokio::test(start_paused = true)]
async fn session_stale_ack_is_noop() {
    let mut p = Pair::new();
    let mut a = p.hub.attach(by("A")).await.ok().unwrap();
    let mut far = p.far();
    let (mut far_rx, mut far_tx) = far.split();
    let data = bytes(1 << 20);
    let mut write = std::pin::pin!(far_tx.write_all(&data));
    assert!(idle(async { write.as_mut().await.unwrap() }).await);
    macro_rules! pump {
        () => {
            tokio::select! {
                _ = &mut write => panic!("записано всё"),
                () = sleep(SEC) => {}
            }
        };
    }
    pump!();
    assert_eq!(arrived(&mut a).len(), RING);
    assert!(a.ack(1000));
    pump!();
    assert_eq!(arrived(&mut a).len(), 1000);
    let sent = RING as u64 + 1000;
    for (n, ok) in [(500, true), (0, true), (1000, true), (sent + 1, false)] {
        assert_eq!(a.ack(n), ok, "{n}");
        pump!();
        assert_eq!(arrived(&mut a).len(), 0, "{n}");
    }
    // Меньшее не вернуло окно назад: от 1000 до 1500 — ровно 500.
    assert!(a.ack(1500));
    pump!();
    assert_eq!(arrived(&mut a).len(), 500);

    let sent = sent + 500;
    let mut b = p.hub.attach(resume("A", &a.hello.sid, 5000)).await.ok().unwrap();
    assert_eq!((b.hello.from, b.hello.reset), (5000, false));
    pump!();
    assert_eq!(arrived(&mut b).len(), RING);
    assert!(a.ack(sent) && a.ack(u64::MAX) && a.input(Bytes::from_static(b"stale")));
    drop(a);
    pump!();
    assert_eq!(arrived(&mut b).len(), 0);
    // Ответ на `ack` больше отправленного — по счёту нового соединения.
    assert!(!b.ack(5000 + RING as u64 + 1));
    assert!(b.input(Bytes::from_static(b"new")));
    pump!();
    let mut typed = [0; 16];
    let n = far_rx.read(&mut typed).await.unwrap();
    assert_eq!(&typed[..n], b"new");
}
