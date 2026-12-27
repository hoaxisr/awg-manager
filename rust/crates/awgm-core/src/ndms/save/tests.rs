use super::*;
use crate::ndms::bus::tests::{hang_up, listen, send_saved, sock_path, unlisten};
use crate::testutil::TmpDir;
use crate::ndms::bus::{self, BusState};
use crate::ndms::transport::tests::{read_req, resp};
use crate::ndms::transport::{self, RciConfig, Stage};
use awgm_devkit::soon as within;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, UnixStream};
use tokio::task::JoinHandle;

/// uptime перед POST в тестах: события считаются от него.
const T0: f64 = 100.0;

pub(super) fn up() -> Option<f64> {
    Some(T0)
}

fn no_up() -> Option<f64> {
    None
}

#[derive(Clone, Copy)]
pub(super) enum Reply {
    Ok,
    After(Duration),
    StatusError,
    Silent,
}

/// Ответ NDMS с отказом, вложенным в дерево (форма B1).
const SAVE_ERROR: &str =
    r#"{"system":{"configuration":{"save":{"status":[{"status":"error","code":"1","message":"flash busy"}]}}}}"#;

/// Фейк RCI: каждый POST сохранения — момент приёма в канал; ответ задаёт `reply`.
pub(super) struct FakeRci {
    pub(super) rci: Rci,
    pub(super) posts: mpsc::UnboundedReceiver<Instant>,
    reply: Arc<Mutex<Reply>>,
}

pub(super) async fn fake_rci(reply: Reply) -> FakeRci {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let (tx, posts) = mpsc::unbounded_channel();
    let reply = Arc::new(Mutex::new(reply));
    let r = reply.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let (tx, r) = (tx.clone(), r.clone());
            tokio::spawn(async move {
                while let Some((head, body)) = read_req(&mut s).await {
                    assert!(head.starts_with("post /rci/ http/1.1"), "{head}");
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(body, json!({"system":{"configuration":{"save":{}}}}));
                    let _ = tx.send(Instant::now());
                    let mode = *r.lock().unwrap();
                    let text = match mode {
                        Reply::Ok => "{}",
                        Reply::After(d) => {
                            tokio::time::sleep(d).await;
                            "{}"
                        }
                        Reply::StatusError => SAVE_ERROR,
                        Reply::Silent => std::future::pending().await,
                    };
                    s.write_all(resp("200 OK", "", text).as_bytes()).await.unwrap();
                }
            });
        }
    });
    FakeRci { rci: transport::spawn(RciConfig { addr, ..RciConfig::router() }), posts, reply }
}

/// Шина с подключённым фейком ndm: `conn` — наш конец соединения шины.
struct UpBus {
    bus: Bus,
    conn: UnixStream,
    path: PathBuf,
    listener: JoinHandle<()>,
    _dir: TmpDir,
}

async fn up_bus() -> UpBus {
    let (dir, path) = sock_path();
    let (mut acc, listener) = listen(&path);
    let bus = bus::spawn(path.clone());
    let conn = within(acc.recv()).await.unwrap();
    within(bus.state().wait_for(|s| *s == BusState::Up)).await.unwrap();
    UpBus { bus, conn, path, listener, _dir: dir }
}

/// Шина без сокета: стартовая попытка и `reconnect()` отказывают — `Down`.
pub(super) async fn down_bus() -> Bus {
    let (_d, path) = sock_path();
    let _ = std::fs::remove_file(&path);
    bus::spawn(path)
}

/// Фейк RCI с ответом `reply` и координатор на живой шине.
async fn on_bus(reply: Reply, uptime: fn() -> Option<f64>) -> (FakeRci, UpBus, Saver, watch::Receiver<SaveStatus>) {
    let f = fake_rci(reply).await;
    let b = up_bus().await;
    let saver = spawn(f.rci.clone(), b.bus.clone(), uptime);
    let st = saver.status();
    (f, b, saver, st)
}

/// То же без шины.
async fn off_bus(reply: Reply) -> (FakeRci, Saver, watch::Receiver<SaveStatus>) {
    let f = fake_rci(reply).await;
    let saver = spawn(f.rci.clone(), down_bus().await, up);
    let st = saver.status();
    (f, saver, st)
}

/// Заказ сохранения; вернуть момент, когда фейк принял его POST.
async fn order(f: &mut FakeRci, saver: &Saver) -> Instant {
    saver.request();
    within(f.posts.recv()).await.unwrap()
}

/// Заказ в полёте, и во время него заказано удержание под снос.
async fn hold_mid_flight(f: &mut FakeRci, saver: &Saver) -> tokio::task::JoinHandle<RemovalHold> {
    order(f, saver).await;
    let s = saver.clone();
    let hold = tokio::spawn(async move { s.hold_for_removal().await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    hold
}

/// Без шины: полёт упал, следующие POST проходят.
async fn failed_flight() -> (FakeRci, Saver, watch::Receiver<SaveStatus>) {
    let (mut f, saver, mut st) = off_bus(Reply::StatusError).await;
    order(&mut f, &saver).await;
    status(&mut st, failed).await;
    *f.reply.lock().unwrap() = Reply::Ok;
    (f, saver, st)
}

async fn status(s: &mut watch::Receiver<SaveStatus>, f: impl FnMut(&SaveStatus) -> bool) -> Instant {
    within(s.wait_for(f)).await.unwrap();
    Instant::now()
}

fn idle(s: &SaveStatus) -> bool {
    *s == SaveStatus::Idle
}

fn failed(s: &SaveStatus) -> bool {
    matches!(s, SaveStatus::Failed(_))
}

#[tokio::test(start_paused = true)]
async fn rci_b11_coalesces_within_3s() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let start = Instant::now();
    for i in 0..5 {
        if i > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        saver.request();
    }
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - start, Duration::from_secs(7));
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(f.posts.try_recv().is_err(), "второй POST");
}

#[tokio::test(start_paused = true)]
async fn rci_b11_max_wait_10s() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let start = Instant::now();
    let s = saver.clone();
    let ticker = tokio::spawn(async move {
        loop {
            s.request();
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - start, Duration::from_secs(10));
    ticker.abort();
}

#[tokio::test(start_paused = true)]
async fn rci_b11_one_in_flight() {
    let (mut f, mut b, saver, _) = on_bus(Reply::Ok, up).await;
    let first = order(&mut f, &saver).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    saver.request();
    // Окно второго заказа кончается на 4-й секунде полёта; полёт открыт до 5-й.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(f.posts.try_recv().is_err(), "второй POST во время полёта");
    send_saved(&mut b.conn, "102").await;
    // Конец первого полёта и старт второго — в один шаг (окно уже истекло).
    let second = within(f.posts.recv()).await.unwrap();
    assert_eq!(second - first, Duration::from_secs(5));
    unlisten(&b.path, b.listener).await;
}

#[tokio::test(start_paused = true)]
async fn rci_b11_ends_on_saved_event_not_post_reply() {
    let (mut f, mut b, saver, mut st) = on_bus(Reply::Ok, up).await;
    let post = order(&mut f, &saver).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(*st.borrow(), SaveStatus::Saving);
    send_saved(&mut b.conn, "104.5").await;
    let end = status(&mut st, idle).await;
    assert_eq!(end - post, Duration::from_secs(1));
    assert_eq!(saver.last_close(), Some(SaveClose::Event));
    unlisten(&b.path, b.listener).await;
}

// [мутация] Событие с raise в тике t0 — чужое сохранение, законченное до POST.
#[tokio::test(start_paused = true)]
async fn rci_b11_stale_event_does_not_close_flight() {
    let (mut f, mut b, saver, mut st) = on_bus(Reply::Ok, up).await;
    let post = order(&mut f, &saver).await;
    send_saved(&mut b.conn, "100.005").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(*st.borrow(), SaveStatus::Saving, "полёт закрыт чужим событием");
    send_saved(&mut b.conn, "102").await;
    let end = status(&mut st, idle).await;
    assert_eq!(end - post, Duration::from_secs(2));
    unlisten(&b.path, b.listener).await;
}

#[tokio::test(start_paused = true)]
async fn rci_b11_cap_30s_without_event() {
    let (mut f, b, saver, mut st) = on_bus(Reply::Ok, up).await;
    let post = order(&mut f, &saver).await;
    let end = status(&mut st, idle).await;
    assert_eq!(end - post, SAVE_EVENT_CAP);
    assert_eq!(saver.last_close(), Some(SaveClose::Cap));
    assert_eq!(*b.bus.state().borrow(), BusState::Up);
    unlisten(&b.path, b.listener).await;
}

#[tokio::test(start_paused = true)]
async fn rci_b11_no_bus_ends_10s_after_open() {
    let (mut f, saver, mut st) = off_bus(Reply::After(Duration::from_secs(4))).await;
    let post = order(&mut f, &saver).await;
    let end = status(&mut st, idle).await;
    assert_eq!(end - post, SAVE_FALLBACK);
    assert_eq!(saver.last_close(), Some(SaveClose::Fallback));
    assert_eq!(saver.last_close().unwrap().to_string(), "fallback");
}

#[tokio::test(start_paused = true)]
async fn rci_b11_no_uptime_ends_10s_after_open() {
    let (mut f, mut b, saver, mut st) = on_bus(Reply::Ok, no_up).await;
    let post = order(&mut f, &saver).await;
    // Без t0 событие не отличить от чужого — полёт им не закрывается.
    tokio::time::sleep(Duration::from_secs(1)).await;
    send_saved(&mut b.conn, "5000").await;
    let end = status(&mut st, idle).await;
    assert_eq!(end - post, SAVE_FALLBACK);
    unlisten(&b.path, b.listener).await;
}

#[tokio::test(start_paused = true)]
async fn rci_b11_bus_down_mid_flight_falls_back() {
    let (mut f, b, saver, mut st) = on_bus(Reply::Ok, up).await;
    let post = order(&mut f, &saver).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    unlisten(&b.path, b.listener).await;
    hang_up(b.conn).await;
    within(b.bus.state().wait_for(|s| *s == BusState::Down)).await.unwrap();
    let end = status(&mut st, idle).await;
    assert_eq!(end - post, SAVE_FALLBACK);
    // Отключение уже записано (W «отключилась во время полёта»): следующий полёт без шины
    // его не повторяет. Мутация: без отметки в ветке `down` → 2 строки, красный.
    saver.request();
    within(saver.flush()).await.unwrap();
    let w: Vec<_> = crate::log::take_lines().into_iter().filter(|l| l.contains("сохранение: шина ndm")).collect();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("во время полёта"), "{w:?}");
}

#[tokio::test(start_paused = true)]
async fn rci_b11_flight_start_reconnects_bus() {
    let mut f = fake_rci(Reply::Ok).await;
    let (_d, path) = sock_path();
    let _ = std::fs::remove_file(&path);
    let bus = bus::spawn(path.clone());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(*bus.state().borrow(), BusState::Down);
    let (mut acc, l) = listen(&path);
    let saver = spawn(f.rci.clone(), bus.clone(), up);
    let mut st = saver.status();
    let post = order(&mut f, &saver).await;
    let mut c = within(acc.recv()).await.unwrap();
    assert_eq!(*bus.state().borrow(), BusState::Up);
    send_saved(&mut c, "103").await;
    let end = status(&mut st, idle).await;
    assert_eq!(end - post, Duration::ZERO);
    assert!(acc.try_recv().is_err(), "попытка сверх одной");
    unlisten(&path, l).await;
}

// Решение владельца 20.12: «шина не подключена» — одна W-строка на отключение, а не на
// каждое сохранение; после подключения шины следующее отключение пишется снова.
// Мутация: без гейта → 3 строки, красный; без сброса на подключении → 1 строка, красный.
#[tokio::test(start_paused = true)]
async fn rci_b11_bus_down_warned_once_per_disconnect() {
    let mut f = fake_rci(Reply::Ok).await;
    let (_d, path) = sock_path();
    let _ = std::fs::remove_file(&path);
    let bus = bus::spawn(path.clone());
    let saver = spawn(f.rci.clone(), bus.clone(), up);
    let warns = || crate::log::take_lines().into_iter().filter(|l| l.contains("сохранение: шина ndm")).count();
    warns();
    for _ in 0..2 {
        saver.request();
        within(saver.flush()).await.unwrap();
        within(f.posts.recv()).await.unwrap();
    }
    assert_eq!(warns(), 1, "на каждое сохранение без шины");
    let (mut acc, l) = listen(&path);
    saver.request();
    let flush = tokio::spawn({
        let s = saver.clone();
        async move { s.flush().await }
    });
    within(f.posts.recv()).await.unwrap();
    let mut c = within(acc.recv()).await.unwrap();
    send_saved(&mut c, "103").await;
    within(flush).await.unwrap().unwrap();
    assert_eq!(warns(), 0, "при подключённой шине");
    unlisten(&path, l).await;
    hang_up(c).await;
    within(bus.state().wait_for(|s| *s == BusState::Down)).await.unwrap();
    for _ in 0..2 {
        saver.request();
        within(saver.flush()).await.unwrap();
        within(f.posts.recv()).await.unwrap();
    }
    assert_eq!(warns(), 1, "новое отключение после подключения");
}

#[tokio::test(start_paused = true)]
async fn rci_b11_post_transport_failure_no_retry_next_request_tries() {
    let (mut f, saver, mut st) = off_bus(Reply::Silent).await;
    order(&mut f, &saver).await;
    status(&mut st, failed).await;
    match &*st.borrow() {
        // Срок ответа RCI (Timeout { stage: Reply }) — его текст и попадает в статус.
        SaveStatus::Failed(m) => assert!(m.ends_with(&Stage::Reply.to_string()), "{m}"),
        s => panic!("{s:?}"),
    }
    *f.reply.lock().unwrap() = Reply::Ok;
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert!(f.posts.try_recv().is_err(), "повтор без заказа");
    assert!(failed(&st.borrow()));
    order(&mut f, &saver).await;
    status(&mut st, idle).await;
}

// [мутация] Отказ во вложенном status — конец полёта сразу, а не ожидание события.
#[tokio::test(start_paused = true)]
async fn rci_b11_save_status_error_is_failed() {
    let (mut f, b, saver, mut st) = on_bus(Reply::StatusError, up).await;
    let post = order(&mut f, &saver).await;
    let end = status(&mut st, failed).await;
    assert_eq!(end - post, Duration::ZERO);
    match &*st.borrow() {
        SaveStatus::Failed(m) => assert!(m.contains("flash busy"), "{m}"),
        s => panic!("{s:?}"),
    }
    unlisten(&b.path, b.listener).await;
}

#[tokio::test(start_paused = true)]
async fn rci_b9_no_save_during_removal_hold_then_5s_pause() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let hold = within(saver.hold_for_removal()).await;
    saver.request();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
    let released = Instant::now();
    drop(hold);
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - released, SAVE_AFTER_REMOVAL);
}

// Go TestSave_NestedHolds: отпускание внутреннего удержания при живом внешнем полёт не
// запускает. Мутация: Release обнуляет счётчик → POST через 5 с после внутреннего, красный.
#[tokio::test(start_paused = true)]
async fn rci_b9_nested_holds_inner_release_no_save() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let outer = within(saver.hold_for_removal()).await;
    let inner = within(saver.hold_for_removal()).await;
    saver.request();
    drop(inner);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(f.posts.try_recv().is_err(), "POST при живом внешнем удержании");
    let released = Instant::now();
    drop(outer);
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - released, SAVE_AFTER_REMOVAL);
}

// Go TestSavePayload_OnlyInCoordinator: сохранение мимо координатора — полёт, которого он
// не видит (ни склейки, ни паузы после сноса, ни ожидания события).
#[test]
fn rci_b11_save_payload_only_in_coordinator() {
    let (mut found, mut saw_save) = (Vec::new(), false);
    for (rel, code) in crate::testutil::prod_sources() {
        let code: String = code.split_whitespace().collect();
        for needle in ["\"configuration\":{\"save\"", "configurationsave"] {
            if !code.contains(needle) {
                continue;
            }
            match rel.as_str() {
                "ndms/save.rs" => saw_save = true,
                _ => found.push((rel.clone(), needle)),
            }
        }
    }
    assert!(saw_save, "сканер не видит save.rs");
    assert!(found.is_empty(), "сохранение мимо координатора: {found:?}");
}

#[tokio::test(start_paused = true)]
async fn rci_b9_hold_waits_for_flight_end() {
    let (mut f, mut b, saver, _) = on_bus(Reply::Ok, up).await;
    order(&mut f, &saver).await;
    let s = saver.clone();
    let hold = tokio::spawn(async move {
        let h = s.hold_for_removal().await;
        (Instant::now(), h)
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!hold.is_finished(), "удержание прошло во время полёта");
    let sent = Instant::now();
    send_saved(&mut b.conn, "102").await;
    let (at, _h) = within(hold).await.unwrap();
    assert_eq!(at, sent);
    unlisten(&b.path, b.listener).await;
}

// [мутация] Удержание без заказа — не «нечего сохранять»: снос вот-вот закажет
// сохранение, остановка ждёт удержание и паузу и сохраняет (Go FlushPending).
#[tokio::test(start_paused = true)]
async fn rci_b9_flush_with_live_hold_waits_and_saves() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let hold = within(saver.hold_for_removal()).await;
    let s = saver.clone();
    let flush = tokio::spawn(async move { s.flush().await });
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!flush.is_finished(), "flush вернулся при живом удержании");
    assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
    let released = Instant::now();
    drop(hold);
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - released, SAVE_AFTER_REMOVAL);
    within(flush).await.unwrap().unwrap();
}

// [мутация] Удержание, заказанное во время полёта, держит и flush: конец полёта — ещё
// не конец сноса (Go Flush ждёт holds == 0 и паузу).
#[tokio::test(start_paused = true)]
async fn rci_b9_flush_waits_hold_requested_mid_flight() {
    let (mut f, mut b, saver, _) = on_bus(Reply::Ok, up).await;
    let hold = hold_mid_flight(&mut f, &saver).await;
    let s = saver.clone();
    let flush = tokio::spawn(async move { s.flush().await });
    tokio::time::sleep(Duration::from_secs(1)).await;
    send_saved(&mut b.conn, "102").await;
    let hold = within(hold).await.unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!flush.is_finished(), "flush вернулся при живом удержании");
    assert!(f.posts.try_recv().is_err(), "POST при живом удержании");
    let released = Instant::now();
    drop(hold);
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - released, SAVE_AFTER_REMOVAL);
    assert!(!flush.is_finished(), "flush вернулся до конца полёта");
    send_saved(&mut b.conn, "200").await;
    within(flush).await.unwrap().unwrap();
    assert!(f.posts.try_recv().is_err(), "лишний POST");
    unlisten(&b.path, b.listener).await;
}

#[tokio::test(start_paused = true)]
async fn rci_b9_flush_with_order_waits_for_hold_and_pause() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let hold = within(saver.hold_for_removal()).await;
    saver.request();
    let s = saver.clone();
    let flush = tokio::spawn(async move { s.flush().await });
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(f.posts.try_recv().is_err(), "flush обошёл удержание");
    let released = Instant::now();
    drop(hold);
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - released, SAVE_AFTER_REMOVAL);
    within(flush).await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn rci_b9_flush_with_order_waits_for_running_pause() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let released = Instant::now();
    drop(within(saver.hold_for_removal()).await);
    tokio::time::sleep(Duration::from_secs(2)).await;
    saver.request();
    within(saver.flush()).await.unwrap();
    let at = within(f.posts.recv()).await.unwrap();
    assert_eq!(at - released, SAVE_AFTER_REMOVAL);
}

// [мутация] Отменённое ожидание удержания снимает его: иначе сохранения встали бы навсегда.
#[tokio::test(start_paused = true)]
async fn rci_b9_cancelled_hold_releases() {
    let (mut f, mut b, saver, _) = on_bus(Reply::Ok, up).await;
    let hold = hold_mid_flight(&mut f, &saver).await;
    hold.abort();
    let _ = hold.await;
    send_saved(&mut b.conn, "102").await;
    order(&mut f, &saver).await;
    unlisten(&b.path, b.listener).await;
}

#[tokio::test(start_paused = true)]
async fn rci_b11_flush_without_changes_is_noop() {
    let (mut f, saver, _) = off_bus(Reply::Ok).await;
    let start = Instant::now();
    saver.flush().await.unwrap();
    assert_eq!(start.elapsed(), Duration::ZERO);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(f.posts.try_recv().is_err(), "POST без правок");
}

#[tokio::test(start_paused = true)]
async fn rci_b11_flush_starts_pending_and_waits_for_end() {
    let (mut f, mut b, saver, _) = on_bus(Reply::Ok, up).await;
    let start = Instant::now();
    saver.request();
    let s = saver.clone();
    let flush = tokio::spawn(async move { s.flush().await });
    let post = within(f.posts.recv()).await.unwrap();
    assert_eq!(post - start, Duration::ZERO, "flush ждал окна");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!flush.is_finished(), "flush вернулся до конца полёта");
    send_saved(&mut b.conn, "102").await;
    within(flush).await.unwrap().unwrap();
    unlisten(&b.path, b.listener).await;
}

// [мутация] Правки упавшего полёта во флеш не попали: flush() при остановке шлёт
// сохранение снова и без нового заказа (rci B2).
#[tokio::test(start_paused = true)]
async fn rci_b11_flush_after_failed_flight_posts_again() {
    let (mut f, saver, st) = failed_flight().await;
    within(saver.flush()).await.unwrap();
    within(f.posts.recv()).await.unwrap();
    assert!(f.posts.try_recv().is_err(), "лишний POST");
    assert_eq!(*st.borrow(), SaveStatus::Idle);
    // Успешный полёт снял отметку: следующий flush флеш не трогает.
    within(saver.flush()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(f.posts.try_recv().is_err(), "POST после успешного сохранения");
}

// [мутация] `unsaved` от прошлого отказа при идущем полёте: flush ждёт этот полёт,
// а не заказывает ещё один после его успеха.
#[tokio::test(start_paused = true)]
async fn rci_b11_flush_during_flight_after_failure_no_extra_post() {
    let (mut f, saver, st) = failed_flight().await;
    order(&mut f, &saver).await;
    within(saver.flush()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(f.posts.try_recv().is_err(), "лишний POST");
    assert_eq!(*st.borrow(), SaveStatus::Idle);
}

#[tokio::test(start_paused = true)]
async fn rci_b11_flush_reports_failure() {
    let (_f, saver, _) = off_bus(Reply::StatusError).await;
    saver.request();
    let e = within(saver.flush()).await.unwrap_err();
    assert!(e.to_string().contains("flash busy"), "{e}");
}
