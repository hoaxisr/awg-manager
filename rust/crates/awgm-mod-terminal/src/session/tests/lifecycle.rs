use super::*;

// Мутации: срок не взводится; взводится при подключении, а не при уходе → красный.
#[tokio::test(start_paused = true)]
async fn session_idle_bound_q2() {
    let mut p = Pair::new();
    let link = p.hub.attach(by("A")).await.ok().unwrap();
    let _far = p.far();
    let (sid, pid) = (link.hello.sid.clone(), p.pids.only());
    // Подключённое окно срока не имеет.
    sleep(2 * IDLE_BOUND).await;
    log::take_lines();
    drop(link);
    sleep(IDLE_BOUND - SEC).await;
    assert!(!dead(pid));
    assert_eq!(log::take_lines(), [""; 0]);
    sleep(2 * SEC).await;
    // Владелец отвечает, когда закрытие кончилось.
    p.hub.close(&sid, "A").await;
    assert!(dead(pid));
    assert_eq!(log::take_lines(), ["I сеанс завершён: сигнал 9, причина: срок без клиента"]);
}

// Мутации: подключение срока не снимает; второй уход его не взводит → красный.
#[tokio::test(start_paused = true)]
async fn session_attach_disarms_idle_q2() {
    let mut p = Pair::new();
    drop(p.hub.attach(by("A")).await);
    let _far = p.far();
    let pid = p.pids.only();
    for _ in 0..2 {
        sleep(IDLE_BOUND - SEC).await;
        let link = p.hub.attach(by("A")).await.ok().unwrap();
        sleep(2 * IDLE_BOUND).await;
        assert!(!dead(pid));
        drop(link);
    }
    sleep(IDLE_BOUND + SEC).await;
    p.hub.close("", "A").await;
    assert!(dead(p.pids.only()));
}

// Мутации: без `hangup`; прежнему — `Closed`; после остановки сеанс создаётся → красный.
#[tokio::test]
async fn session_shutdown_hangs_up_b18() {
    let d = TmpDir::new("stop");
    let f = d.join("f");
    let mut said = from_child(&f);
    let (hub, pids, _k) = sh(&format!("trap 'echo hup >{}; exit 5' HUP; echo R; {STAY}", f.display()));
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R").await;
    log::take_lines();
    within("shutdown", hub.shutdown()).await;
    assert!(dead(pids.only()));
    assert_eq!(line(&mut said).await, "hup");
    assert_eq!(within("gone", &mut a.link.gone).await, Ok(Gone::Stopping));
    assert_eq!(log::take_lines(), ["I сеанс завершён: код 5, причина: остановка модуля"]);
    assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::Stopping));
    within("close", hub.close(&a.sid(), "A")).await;
    within("shutdown", hub.shutdown()).await;

    // Без сеанса — так же.
    let (hub, pids, _k) = sh(EVAL);
    within("shutdown", hub.shutdown()).await;
    assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::Stopping));
    assert_eq!(pids.all(), [0i32; 0]);
}

// Программа не выходит по SIGHUP; в очереди за закрытием — подключение, за ним остановка. Второй
// программы нет: иначе срок трубки шёл бы дважды. Мутация: `attach` признак не смотрит → красный.
#[tokio::test(start_paused = true)]
async fn session_stopping_refuses_queued_attach() {
    let mut p = Pair::new();
    let link = p.hub.attach(by("A")).await.ok().unwrap();
    let _far = p.far();
    let sid = link.hello.sid.clone();
    let (t, hub) = (Instant::now(), &p.hub);
    // `join!` опрашивает по порядку, и команды встают в очередь так же.
    let (_, link, ()) = tokio::join!(hub.close(&sid, "A"), hub.attach(by("A")), hub.shutdown());
    assert_eq!(link.err(), Some(Refuse::Stopping));
    assert!(dead(p.pids.only()));
    assert!(t.elapsed() < HUP_BOUND + SEC, "{:?}", t.elapsed());
}

// Строки — целиком: лишнему в них неоткуда взяться. Мутация: `sid` в строке о создании → красный.
#[tokio::test]
async fn session_log_has_no_secrets_b33() {
    let (hub, _p, _k) = sh(EVAL);
    log::take_lines();
    let mut a = Win::new(&hub, by("CLIENTX")).await;
    a.until("R").await;
    // `exec`: оболочка, читающая терминал, может выйти и по отказу чтения, а не по SIGHUP.
    a.say("echo hunter2; exec sleep 1000\n");
    a.until("hunter2").await;
    let mut b = Win::new(&hub, take("CLIENTY")).await;
    b.until("hunter2").await;
    within("close", hub.close(&b.sid(), "CLIENTY")).await;
    let mut c = Win::new(&hub, by("CLIENTX")).await;
    c.until("R").await;
    c.say("exit 3\n");
    c.exit().await;
    // Строка о выходе — раньше ответа на следующую команду.
    hub.close("", "").await;
    assert_eq!(
        log::take_lines(),
        [
            "I сеанс создан",
            "I подключение",
            "I перехват",
            "I сеанс завершён: сигнал 1, причина: закрыт со страницы",
            "I сеанс создан",
            "I подключение",
            "I сеанс завершён: код 3, причина: выход оболочки",
        ]
    );
}
