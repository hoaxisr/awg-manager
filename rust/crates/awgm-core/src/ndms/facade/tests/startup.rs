//! Тесты запуска, остановки и чтений роутера.

use super::*;

// Мутация: скрипты до списка (или читатель после) → красный.
#[tokio::test]
async fn rci_b13_start_order_reader_then_list_then_scripts() {
    let (f, d) = (fake().await, Dirs::new());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (s, spool, ndm) = (seen.clone(), d.spool(), d.ndm());
    *f.on_list.lock().unwrap() = Some(Box::new(move || s.lock().unwrap().push((spool.is_dir(), scripts(&ndm)))));
    let _r = started(&f, &d).await;
    assert_eq!(*seen.lock().unwrap(), vec![(true, 0)], "в момент списка: spool есть, скриптов нет");
    assert_eq!(scripts(&d.ndm()), HOOK_DIRS.len());
}

#[tokio::test]
async fn rci_b13_hook_reaches_iface_map() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    let m = within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
    assert_eq!(m["OpkgTun10"].conf, "running");
    let mut spool = std::fs::OpenOptions::new().append(true).open(d.spool().join(SPOOL_FILE)).unwrap();
    spool
        .write_all(b"type=iflayerchanged&id=OpkgTun10&system_name=opkgtun10&layer=conf&level=disabled&address=&t=1.5\n")
        .unwrap();
    within(async {
        loop {
            let m = r.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
            if m["OpkgTun10"].conf == "disabled" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(f.gets(), 1, "хук применён без нового списка");
}

/// I-1: читатель кончился сам (каталог spool снесли) — `Running` это отдаёт, `serve`
/// останавливается; до того сигнал молчит.
// Мутация: насос без сигнала конца → `within` не дожидается, красный.
#[tokio::test]
async fn rci_b13_reader_end_is_observable() {
    let (f, d) = (fake().await, Dirs::new());
    let r = started(&f, &d).await;
    assert!(tokio::time::timeout(Duration::from_millis(200), r.reader_end()).await.is_err(), "конец без причины");
    let end = r.reader_end();
    std::fs::remove_dir_all(d.spool()).unwrap();
    within(end).await;
    within(r.shutdown()).await.unwrap();
}

#[tokio::test]
async fn rci_start_first_list_failure_is_not_fatal() {
    let (f, d) = (fake().await, Dirs::new());
    f.fail_list.store(true, SeqCst);
    let r = started(&f, &d).await;
    assert_eq!(scripts(&d.ndm()), HOOK_DIRS.len());
    f.fail_list.store(false, SeqCst);
    within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
    assert_eq!(f.gets(), 2);
}

#[tokio::test]
async fn rci_start_hook_install_failure_is_error_and_stops_reader() {
    let (f, d) = (fake().await, Dirs::new());
    std::fs::write(d.ndm(), b"not a dir").unwrap();
    match within(start(d.cfg(f.addr), empty())).await {
        Err(StartError::Hooks(_)) => {}
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("start при негодном ndm_dir"),
    }
    assert!(!d.spool().exists(), "каталог spool остался");
}

/// Шина с фейком ndm: на каждый POST сохранения — `ConfigurationSaved` позже T0, полёт
/// закрывается событием, а не запасной границей 10 с.
fn bus_answers_saves(f: &mut Fake, d: &Dirs) -> NdmsConfig {
    let path = d.d.join("bus.sock");
    let (mut acc, _listener) = listen(&path);
    let (_, dead) = mpsc::unbounded_channel();
    let mut saved = std::mem::replace(&mut f.saved_rx, dead);
    tokio::spawn(async move {
        let mut conn = acc.recv().await.unwrap();
        while saved.recv().await.is_some() {
            send_saved(&mut conn, "101.5").await;
        }
    });
    NdmsConfig { bus_socket: path, ..d.cfg(f.addr) }
}

#[tokio::test]
async fn rci_shutdown_flushes_pending_save_then_removes_spool() {
    let (mut f, d) = (fake().await, Dirs::new());
    let cfg = bus_answers_saves(&mut f, &d);
    let r = within(start(cfg, empty())).await.unwrap().0;
    r.ndms.write(&json!({"interface":{}}), tolerate_none).await.unwrap();
    assert_eq!(f.saves(), 0, "окно склейки ещё не прошло");
    within(r.shutdown()).await.unwrap();
    assert_eq!(f.saves(), 1, "POST сохранения до возврата shutdown");
    assert!(!d.spool().exists());
}

#[tokio::test]
async fn rci_shutdown_without_changes_sends_no_save() {
    let (mut f, d) = (fake().await, Dirs::new());
    let cfg = bus_answers_saves(&mut f, &d);
    let r = within(start(cfg, empty())).await.unwrap().0;
    within(r.shutdown()).await.unwrap();
    assert_eq!(f.saves(), 0);
    assert!(!d.spool().exists());
}

// Забытое удержание сноса не вешает остановку: граница, затем spool снят.
// Мутация: flush без границы → тест висит до `within` (красный).
#[tokio::test(start_paused = true)]
async fn rci_shutdown_flush_bounded_with_live_hold() {
    let d = Dirs::new();
    let rci = transport::spawn(RciConfig::router());
    let bus = bus::spawn(d.d.join("no-bus.sock"));
    let saver = save::spawn(rci.clone(), bus.clone(), up);
    let ifaces = ifaces::spawn(rci.clone(), d.d.join("sysfs"));
    let (reader, _hooks) = hooks::spawn_reader(d.lock()).unwrap();
    let r = Running { ndms: Ndms::new(rci, ifaces, saver, Watchers::default(), d.d.join("sysfs"), empty()), reader, reader_end: Arc::default() };
    let _hold = r.ndms.saver().hold_for_removal().await;
    let t = tokio::time::Instant::now();
    let e = tokio::time::timeout(SHUTDOWN_FLUSH_BOUND * 2, r.shutdown()).await.expect("остановка зависла");
    assert!(e.is_err());
    assert_eq!(t.elapsed(), SHUTDOWN_FLUSH_BOUND);
    assert!(!d.spool().exists());
}

/// GET /api/health по сырому TCP: статусная строка ответа.
async fn health(addr: SocketAddr) -> String {
    use tokio::io::AsyncReadExt;
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    String::from_utf8_lossy(&out).lines().next().unwrap_or_default().to_owned()
}

// Мутация: `stop` не доходит до остановки HTTP → `within` не дожидается, красный.
#[tokio::test]
async fn serve_stop_signal_stops_cleanly() {
    let (f, d) = (fake().await, Dirs::new());
    let l = First::any();
    let addr = l.addr().into();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(crate::serve_with(l, d.cfg(f.addr), crate::test_env(&d.d), async move {
        let _ = stop_rx.await;
    }));
    within(async {
        while scripts(&d.ndm()) < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(within(health(addr)).await.contains(" 200 "));
    stop_tx.send(()).unwrap();
    within(task).await.unwrap().unwrap();
    assert!(!d.spool().exists(), "spool не снят");
    assert_eq!(f.saves(), 0, "сохранение без правок");
}

// I-1: читатель кончился сам → обычная остановка и код ≠ 0 с причиной.
// Мутация: без ветки reader_end в select → serve не выходит, красный.
#[tokio::test]
async fn serve_reader_end_stops_with_error() {
    let (f, d) = (fake().await, Dirs::new());
    let task = tokio::spawn(crate::serve_with(First::any(), d.cfg(f.addr), crate::test_env(&d.d), std::future::pending()));
    within(async {
        while scripts(&d.ndm()) < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    std::fs::remove_dir_all(d.spool()).unwrap();
    let e = within(task).await.unwrap().unwrap_err();
    assert!(e.contains("читатель spool"), "{e}");
}

// M-5: сигнал во время старта (ndm молчит на первом списке) — старт брошен сразу, а не
// после срока RCI; spool снят, как после обычной остановки.
// Мутация: старт без select на сигнал → ждёт срок RCI 30 с, `within` 10 с красный.
#[tokio::test]
async fn serve_stop_during_start_aborts_start() {
    let d = Dirs::new();
    // RCI принимает соединение и молчит; приём — признак «старт ждёт первый список».
    let rci = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rci_addr = rci.local_addr().unwrap();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut s, _) = rci.accept().await.unwrap();
        let _ = stop_tx.send(());
        let _ = read_req(&mut s).await;
        std::future::pending::<()>().await;
    });
    let mut cfg = d.cfg(rci_addr);
    cfg.rci.timeout = Duration::from_secs(30);
    let r = within(crate::serve_with(First::any(), cfg, crate::test_env(&d.d), async move {
        let _ = stop_rx.await;
    }))
    .await;
    assert_eq!(r, Ok(()));
    assert!(!d.spool().exists(), "spool не снят");
}

// Чужой замок держателя группы взят, пока старт ещё ждёт первый список: служба вне AWGM,
// стартующая с роутером, не опередит ядро. Мутация: `exclusive.start()` после старта канала
// или без него → замок свободен, красный.
#[tokio::test]
async fn serve_takes_exclusive_locks_before_ndms() {
    use crate::module::exclusive::tests::{member, service};
    let d = Dirs::new();
    std::fs::write(d.d.join("core.json"), r#"{"schema":1,"exclusive":{"routing":"shoes"}}"#).unwrap();
    let rci = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = d.cfg(rci.local_addr().unwrap());
    let mut env = crate::test_env(&d.d);
    env.modules = crate::module::Registry::of(vec![member("shoes", true)]);
    let root = env.root.clone();
    let (stop_tx, stop_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(crate::serve_with(First::any(), cfg, env, async move {
        let _ = stop_rx.await;
    }));
    let _conn = within(rci.accept()).await.unwrap();
    assert!(service(&root).is_none());
    stop_tx.send(()).unwrap();
    within(task).await.unwrap().unwrap();
    assert!(service(&root).is_some(), "замок пережил ядро");
}

// R001. Мутация: не ждать записей в полёте → сохранение раньше ответа на запись, красный.
#[tokio::test(start_paused = true)]
async fn shutdown_waits_inflight_write_before_flush() {
    const DELAY: Duration = Duration::from_secs(20);
    let c = chan().await;
    c.f.rule("slow", Reply::Delay(DELAY, Box::new(Reply::Ok)));
    let n = c.r.ndms.clone();
    let w = tokio::spawn(async move { n.write(&json!({"ip":{"slow":{}}}), tolerate_none).await });
    first_post(&c.f).await;
    let n = c.r.ndms.clone();
    let mut sd = Box::pin(c.r.shutdown());
    // Один опрос: приём закрыт, остановка ждёт запись в полёте.
    tokio::select! {
        biased;
        _ = &mut sd => panic!("остановка не дождалась записи"),
        () = std::future::ready(()) => {}
    }
    assert!(matches!(n.write(&json!({"ip":{"late":{}}}), tolerate_none).await, Err(WriteError::Closed)));
    // Без `within`: граница сохранения без шины (`SAVE_FALLBACK`) длиннее его потолка.
    sd.await.unwrap();
    w.await.unwrap().unwrap();
    let reqs = c.f.requests();
    let slow = reqs.iter().find(|r| r.body.to_string().contains("slow")).unwrap().at;
    let save = reqs.iter().find(|r| r.body == save_body()).expect("сохранения нет").at;
    assert!(save >= slow + DELAY, "сохранение до ответа на запись");
    assert!(!reqs.iter().any(|r| r.body.to_string().contains("late")));
}

// П6. Формы ответа: числа — KN-1810, 5.2 (24.12.2026); строки — живой роутер 20.08.2026
// (`internal/ndms/query/http_proxy_test.go`). Мутации: порт по умолчанию вместо присланного;
// выключенная политика как пороги прошивки; окно в секундах; ноль — годное число → красный.
#[tokio::test]
async fn http_config_parses_router_forms() {
    let c = chan().await;
    let cfg = |port, threshold, minutes: u64| HttpConfig { port, lockout: Lockout { threshold, window: Duration::from_secs(minutes * 60) } };
    const POLICY: &str = r#"{"security-level":{"public":true},"lockout-policy":{"enable":true,"threshold":5,"duration":15,"observation-window":3},"ssl":{"enable":false,"port":"443"},"proxy":{"awgm":{"upstream":{"port":"2222"}}}}"#;
    for (body, want) in [
        (POLICY, cfg(80, 5, 3)),
        (r#"{"port":"81","lockout-policy":{"threshold":"4","duration":"15","observation-window":"10"}}"#, cfg(81, 4, 10)),
        (r#"{"port":8080,"security-level":{"public":true}}"#, cfg(8080, 5, 3)),
        (r#"{"lockout-policy":{"enable":false,"threshold":7,"duration":15,"observation-window":9}}"#, cfg(80, u32::MAX, 3)),
        (r#"{"lockout-policy":{"enable":false}}"#, cfg(80, u32::MAX, 3)),
    ] {
        c.f.clear_rules();
        c.f.get_rule("/rci/show/rc/ip/http", Reply::Raw(body));
        assert_eq!(c.r.ndms.http_config().await.unwrap(), want, "{body}");
    }
    c.f.clear();
    c.r.ndms.http_config().await.unwrap();
    c.r.ndms.http_config().await.unwrap();
    assert_eq!(c.f.gets("/rci/show/rc/ip/http"), 2, "кэша нет");
    // Порог, который не разобрать, угадывать нельзя: ошибка вверх — бан всего веб-сервера роутера.
    for body in [
        "[]",
        r#"{"port":"много"}"#,
        r#"{"port":0}"#,
        r#"{"port":65536}"#,
        r#"{"lockout-policy":{"enable":true}}"#,
        r#"{"lockout-policy":{"enable":true,"threshold":"x","observation-window":3}}"#,
        r#"{"lockout-policy":{"enable":true,"threshold":5}}"#,
        r#"{"lockout-policy":{"enable":true,"threshold":0,"observation-window":3}}"#,
        r#"{"lockout-policy":{"threshold":"5","observation-window":"0"}}"#,
    ] {
        c.f.clear_rules();
        c.f.get_rule("/rci/show/rc/ip/http", Reply::Raw(body));
        assert!(matches!(c.r.ndms.http_config().await, Err(RciError::Body { .. })), "{body}");
    }
    c.f.clear_rules();
    c.f.get_rule("/rci/show/rc/ip/http", Reply::Transport);
    assert!(matches!(c.r.ndms.http_config().await, Err(RciError::Lost { .. })));
}

// П6. Адреса в карте нет — спрашивает список, пока не найдёт. Мутации: без списка → `None` навсегда;
// неразобранный адрес — `None` → красный.
#[tokio::test]
async fn lan_address_is_bridge0() {
    let c = chan().await;
    let addr = async || c.r.ndms.lan_address().await;
    c.f.set_iface("Bridge0", json!({"address": ""}));
    assert_eq!(addr().await.unwrap(), None, "адреса у записи нет");
    c.f.rule("", Reply::FailList);
    assert!(addr().await.is_err());
    c.f.clear_rules();
    c.f.drop_iface("Bridge0");
    assert_eq!(addr().await.unwrap(), None);
    c.f.set_iface("Bridge0", json!({"address": "10.0.0.1/24"}));
    assert!(matches!(addr().await, Err(RciError::Body { msg, .. }) if msg.contains("10.0.0.1/24")));
    c.f.set_iface("Bridge0", json!({"address": "127.0.0.2"}));
    c.f.set_iface("Bridge1", json!({"address": "127.0.0.3"}));
    assert_eq!(addr().await.unwrap(), Some(Ipv4Addr::new(127, 0, 0, 2)));
}

// Адрес есть в карте — списка нет, даже под `ListHold` и при «грязной» карте; смену адреса несёт хук.
// Мутации: `confirm`; `snapshot` вместо карты как есть → вход ждёт удержания, красный.
#[tokio::test]
async fn lan_address_follows_hooks_without_lists() {
    let c = chan().await;
    c.f.set_iface("Bridge0", json!({"address": "127.0.0.2"}));
    let ifaces = c.r.ndms.ifaces();
    ifaces.confirm("Bridge0").await.unwrap();
    ifaces.mark_dirty();
    let _hold = ifaces.hold_lists().await;
    c.f.clear();
    for ip in [[127, 0, 0, 2], [127, 0, 0, 3]].map(Ipv4Addr::from) {
        let hook = |address: String| Hook { kind: HookKind::IfIpChanged, id: "Bridge0".into(), system_name: "br0".into(), layer: String::new(), level: String::new(), address };
        ifaces.apply(hook(ip.to_string()));
        // Без адреса — прежний: мост его потерял или ещё не получил.
        ifaces.apply(hook(String::new()));
        assert_eq!(within(c.r.ndms.lan_address()).await.unwrap(), Some(ip));
    }
    assert!(c.f.requests().is_empty(), "{:?}", c.f.requests());
}
