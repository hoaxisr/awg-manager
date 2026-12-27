use super::*;

// Мутации: `open` в `Hub::spawn`; `sid` постоянный → красный (второе — в
// `session_exit_follows_leader_not_eof`).
#[tokio::test]
async fn session_created_by_attach_b5() {
    let (hub, pids, _k) = sh(EVAL);
    // Ответ пришёл — владелец уже работал.
    hub.close("нет", "A").await;
    assert_eq!(pids.all(), [0i32; 0]);
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R").await;
    let sid = a.sid();
    assert!(sid.len() == 32 && sid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{sid}");
    let again = Win::new(&hub, by("A")).await;
    assert_eq!(again.sid(), sid);
    assert!(!dead(pids.only()));
}

// B7. Мутации: без записи в журнал; `NoLogin` как `Spawn` → красный.
#[tokio::test]
async fn session_no_login_refused_b7() {
    let d = TmpDir::new("nologin");
    let at = pty::LOGIN.map(|p| d.join(&p[1..]));
    let hub = Hub::spawn(Cfg::login(&[&at[0], &at[1], &at[2]]));
    log::take_lines();
    for _ in 0..2 {
        assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::NoLogin));
    }
    assert_eq!(log::take_lines(), ["W login не найден"; 2]);
}

// B6, B8: программа — первая найденная, `PATH` — модуля. Мутации: `PATH` не передан; брать
// первый путь без проверки → красный.
#[tokio::test]
async fn session_login_is_first_existing_b6() {
    let cfg = Cfg::login(&[Path::new("/нет/login"), Path::new("/usr/bin/env")]);
    assert_eq!((cfg.idle, cfg.hup), (IDLE_BOUND, HUP_BOUND));
    let hub = Hub::spawn(cfg);
    let mut a = Win::new(&hub, by("A")).await;
    assert_eq!(a.exit().await, Exit::Code(0));
    let out = String::from_utf8(a.got).unwrap();
    assert!(out.lines().any(|l| l == format!("PATH={}", std::env::var("PATH").unwrap())), "{out}");
}

// Мутация: текст отказа не в журнале → красный.
#[tokio::test]
async fn session_spawn_failure_is_logged() {
    let hub = Hub::spawn(Cfg { open: Box::new(|_| Err(Refuse::Spawn("нет памяти".into()))), idle: SEC, hup: SEC });
    log::take_lines();
    assert_eq!(hub.attach(by("A")).await.err(), Some(Refuse::Spawn("нет памяти".into())));
    assert_eq!(log::take_lines(), ["E сеанс не создан: нет памяти"]);
}

// Новому окну — SIGWINCH и при прежнем размере; прежний — тот, что стоит сейчас, а не при
// запуске. Сигналы получают разные программы: пришедший посреди обработки оболочка теряет.
// Мутации: без `winch`; `Link::resize` пустой; размер после него не запомнен → красный.
#[tokio::test]
async fn session_fresh_attach_redraws_b23() {
    let size = Size::new(90, 20).unwrap();
    let one = |n: u8| format!("sh -c 'trap \"echo W{n}; exit\" WINCH; echo R{n}; {STAY}'");
    let (hub, _p, _k) = sh(&format!("{}; {}", one(1), one(2)));
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R1").await;
    a.link.resize(size);
    a.until("W1\r\nR2").await;
    let mut b = Win::new(&hub, Attach { size, ..take("B") }).await;
    b.until("W2").await;
}

// Размер окна стоит к ответу на подключение. Мутации: не ставить; ставить только при `reset` →
// красный.
#[tokio::test]
async fn session_attach_sets_size_b11() {
    let size = |c, r| Size::new(c, r).unwrap();
    let (hub, _p, _k) = sh(EVAL);
    let mut a = Win::new(&hub, Attach { size: size(70, 10), ..by("A") }).await;
    a.until("R").await;
    a.say("stty size\n");
    a.until("10 70\n").await;
    let mut b = Win::new(&hub, Attach { size: size(100, 30), ..take("B") }).await;
    b.say("stty size\n");
    b.until("30 100\n").await;
    let mut c = Win::new(&hub, Attach { size: size(120, 40), ..resume("B", &b.sid(), b.end()) }).await;
    assert!(!c.link.hello.reset);
    c.say("stty size\n");
    c.until("40 120\n").await;
}
