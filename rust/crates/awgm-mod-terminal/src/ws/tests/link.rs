//! Пинги и пропавший или вставший клиент.

use super::*;

// Мутации: без пинга; шаг вдвое больше → красный.
#[tokio::test(start_paused = true)]
async fn ws_keepalive_pings_b27() {
    let mut p = Pair::new();
    let s = Srv::new(&p.hub);
    let t = Instant::now();
    let mut a = s.open(A).await;
    let _far = p.far();
    for i in 1..=3 {
        assert!(matches!(a.next().await, Some(Msg::Ping(_))));
        assert_eq!(t.elapsed().as_secs(), i * PING_EVERY.as_secs());
    }
    // Ответ на третий уходит здесь.
    a.ws.flush().await.unwrap();
    sleep(PONG_BOUND + SEC).await;
    assert!(busy(&s).await);
}

// Перехват и кадр готовы разом: владелец сеанса в очереди рантайма раньше задачи соединения. Кадр
// негодный — по коду видно, что взято первым. Мутация: чтение раньше `gone` → красный.
#[tokio::test(start_paused = true)]
async fn ws_takeover_beats_arrived_frame() {
    let mut p = Pair::new();
    let mut a = Srv::new(&p.hub).open(A).await;
    let _far = p.far();
    let (b, ()) = tokio::join!(p.hub.attach(attach(&format!("{B}&takeover=1")).unwrap()), a.text("{"));
    assert!(b.is_ok());
    assert_eq!(a.code().await, TAKEN);
}

// Клиент пропал. Мутации: без срока; срок вдвое больше; `hangup` по таймеру → красный.
#[tokio::test(start_paused = true)]
async fn ws_missed_pong_drops_link_keeps_session() {
    let mut p = Pair::new();
    let s = Srv::new(&p.hub);
    let mut a = s.open(A).await;
    let _far = p.far();
    sleep(PING_EVERY + PONG_BOUND - SEC).await;
    assert!(busy(&s).await);
    sleep(2 * SEC).await;
    s.conns.drained(HOUR).await;
    assert!(!dead(p.pids.only()));
    assert!(matches!(a.next().await, Some(Msg::Ping(_))));
    assert_eq!(a.next().await, None);
    let b = s.open(&format!("{A}&sid={}&have=0", a.sid())).await;
    assert_eq!((b.sid(), &b.hello()["reset"]), (a.sid(), &json!(false)));
}

// Клиент перестал читать, а вывод идёт. Мутации: запись кадра вне `select`; срок — от отправки
// пинга, а не от его времени → красный.
#[tokio::test(start_paused = true)]
async fn ws_stalled_client_dropped_and_takeover_works() {
    for takeover in [false, true] {
        let mut p = Pair::new();
        let s = Srv::new(&p.hub);
        let mut a = Win::new(s.dial(1024), A).await;
        let mut far = p.far();
        let writer = tokio::spawn(async move { far.write_all(&bytes(1 << 20)).await.map(|()| far) });
        if takeover {
            sleep(SEC).await;
            let t = Instant::now();
            let b = within("второе окно", s.open(&format!("{B}&takeover=1"))).await;
            assert!(t.elapsed() < SEC && b.sid() == a.sid());
            drop(b);
            // Прежнее не читает и закрытия: срок — и ему.
            s.conns.drained(HOUR).await;
            assert!(t.elapsed() < PONG_BOUND + SEC, "{:?}", t.elapsed());
        } else {
            sleep(PING_EVERY + PONG_BOUND - SEC).await;
            assert!(busy(&s).await);
            assert!(!writer.is_finished());
            sleep(2 * SEC).await;
            assert!(!busy(&s).await);
            while a.next().await.is_some() {}
        }
        assert!(!dead(p.pids.only()));
        writer.abort();
    }
}

// Клиент шлёт только `ack`: пингов он не прочёл и на них не ответил. Мутация: считать только
// pong → красный.
#[tokio::test(start_paused = true)]
async fn ws_any_frame_counts_as_alive() {
    let mut p = Pair::new();
    let s = Srv::new(&p.hub);
    let mut a = s.open(A).await;
    let _far = p.far();
    sleep(SEC).await;
    for _ in 0..3 {
        sleep(PING_EVERY).await;
        a.text(r#"{"t":"ack","n":0}"#).await;
    }
    sleep(PONG_BOUND).await;
    assert!(busy(&s).await);
}

// Кадр пришёл, и срок вышел, пока модуль не работал, — клиент жив. Сокет, а не канал в памяти: о
// кадре и о сроке задача соединения узнаёт сразу обо всём. Мутация: `select` без `biased` → красный.
#[tokio::test(start_paused = true)]
async fn ws_arrived_frame_beats_deadline() {
    let mut p = Pair::new();
    let s = Srv::new(&p.hub);
    let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
    s.host(theirs);
    let mut a = Win::new(ours, A).await;
    let _far = p.far();
    for i in 0..20 {
        // Пинг ушёл — срок идёт.
        assert!(matches!(a.next().await, Some(Msg::Ping(_))), "{i}");
        // Уступает `advance` уже после перевода часов.
        a.ws.send(Msg::text(r#"{"t":"ack","n":0}"#)).await.unwrap();
        advance(PONG_BOUND + Duration::from_millis(1)).await;
    }
    assert!(busy(&s).await);
}
