use super::*;
use awgm_devkit::TmpDir;
use serde_json::{Value, json};
use std::cell::Cell;
use std::future::poll_fn;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::pin::{Pin, pin};
use std::task::Poll;
use tokio::task::yield_now;
use tokio::time::timeout;

const HOUR: Duration = Duration::from_secs(3600);

thread_local! {
    static BOOT: Cell<u64> = const { Cell::new(1_000_000) };
}

fn boot() -> u64 {
    BOOT.get()
}

/// Идут обои часы: памяти и файла.
async fn pass(secs: u64) {
    BOOT.set(BOOT.get() + secs);
    tokio::time::advance(Duration::from_secs(secs)).await;
    yield_now().await;
}

fn who(login: &str) -> Who {
    Who { login: login.into(), method: Method::Router }
}

/// Каталога состояния ещё нет: его создаёт первая запись.
fn path(d: &Path) -> PathBuf {
    d.join("run/auth.json")
}

fn open(d: &Path) -> Sessions {
    Sessions::load(path(d), HOUR, boot).0
}

fn live(l: Lookup) -> Option<Lease> {
    match l {
        Lookup::Live(l) => Some(l),
        Lookup::Gone => None,
    }
}

fn lease(s: &Sessions, token: &str) -> Lease {
    live(s.lookup(token)).unwrap()
}

fn file(d: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path(d)).unwrap()).unwrap()
}

/// Один опрос.
async fn ready(mut f: Pin<&mut impl Future<Output = ()>>) -> bool {
    poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx).is_ready())).await
}

/// Сколько ждали конца аренды; не дольше суток.
async fn until_end(l: &Lease) -> Duration {
    let t = Instant::now();
    timeout(24 * HOUR, l.ended()).await.expect("аренда не кончилась");
    t.elapsed()
}

/// Таймер tokio округляет до миллисекунды вверх.
fn about(got: Duration, want: Duration) {
    assert!(got >= want && got < want + Duration::from_millis(10), "{got:?} вместо {want:?}");
}

/// Запись файла отказывает (и у root): на месте временного — непустой каталог.
fn break_writes(d: &Path) -> PathBuf {
    let part = d.join("run/auth.json.part");
    std::fs::create_dir_all(part.join("x")).unwrap();
    part
}

#[tokio::test(start_paused = true)]
async fn session_slides_on_lookup() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    pass(59 * 60).await;
    assert!(live(s.lookup(&t)).is_some());
    pass(59 * 60).await;
    assert!(s.peek(&t).is_some());
    pass(2 * 60).await;
    assert!(live(s.lookup(&t)).is_none());
    assert!(live(s.lookup("чужой")).is_none());
}

#[tokio::test(start_paused = true)]
async fn session_peek_does_not_slide() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    pass(59 * 60).await;
    assert_eq!(s.peek(&t), Some(who("admin")));
    pass(2 * 60).await;
    assert_eq!(s.peek(&t), None);
}

// Задача истечения ещё не просыпалась: срок сверяет само обращение, а продление кончившуюся
// сессию не возвращает.
#[tokio::test(start_paused = true)]
async fn session_expired_is_gone_before_the_sweep() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    let l = lease(&s, &t);
    pass(30 * 60).await;
    s.set_ttl(Duration::from_secs(10 * 60));
    l.touch();
    assert_eq!(s.peek(&t), None);
    assert!(live(s.lookup(&t)).is_none());
}

#[tokio::test(start_paused = true)]
async fn session_lease_ends_on_end_expiry_and_ttl_change() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    // Выход.
    let t = s.create(who("admin"), None);
    let mut f = pin!(lease(&s, &t).ended());
    assert!(!ready(f.as_mut()).await);
    s.end(&t);
    assert!(ready(f.as_mut()).await);
    assert!(live(s.lookup(&t)).is_none());
    // Истечение: обращений нет, кончает задача. Она уже спит, и без срока: сессий нет.
    yield_now().await;
    let l = lease(&s, &s.create(who("admin"), None));
    assert!(!ready(pin!(l.ended())).await);
    about(until_end(&l).await, HOUR);
    // Смена срока: считается от последнего обращения; кому ещё не вышел — живёт до нового.
    let l = lease(&s, &s.create(who("admin"), None));
    pass(30 * 60).await;
    s.set_ttl(2 * HOUR);
    about(until_end(&l).await, Duration::from_secs(90 * 60));
    let l = lease(&s, &s.create(who("admin"), None));
    pass(30 * 60).await;
    assert!(!ready(pin!(l.ended())).await);
    s.set_ttl(Duration::from_secs(10 * 60));
    about(until_end(&l).await, Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn session_lease_ready_if_ended_before_first_poll() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    let l = lease(&s, &t);
    let before = l.ended();
    s.end(&t);
    assert!(ready(pin!(before)).await);
    assert!(ready(pin!(l.ended())).await);
}

#[tokio::test(start_paused = true)]
async fn session_lease_touch_slides() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    let l = lease(&s, &t);
    pass(59 * 60).await;
    l.touch();
    pass(59 * 60).await;
    assert!(s.peek(&t).is_some());
    about(until_end(&l).await, Duration::from_secs(60));
}

#[tokio::test(start_paused = true)]
async fn session_expiry_task_not_woken_by_slide() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    yield_now().await;
    let before = s.state().sweeps;
    assert!(before > 0);
    pass(30 * 60).await;
    for _ in 0..1000 {
        assert!(live(s.lookup(&t)).is_some());
        yield_now().await;
    }
    assert_eq!(s.state().sweeps, before);
    // Срок — от последнего обращения, хотя спать задача легла до продления.
    let l = lease(&s, &t);
    about(until_end(&l).await, HOUR);
}

#[tokio::test(start_paused = true)]
async fn session_relogin_ends_previous() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let old = s.create(who("admin"), None);
    let l = lease(&s, &old);
    let new = s.create(who("root"), Some(&old));
    assert!(live(s.lookup(&old)).is_none());
    assert!(ready(pin!(l.ended())).await);
    assert_eq!(s.peek(&new), Some(who("root")));
    assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 1);
    // Чужая cookie никого не завершает.
    s.create(who("admin"), Some("чужой"));
    assert!(s.peek(&new).is_some());
    assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn session_write_failure_keeps_login() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let part = break_writes(&d);
    log::take_lines();
    let t = s.create(who("admin"), None);
    assert!(live(s.lookup(&t)).is_some());
    let lines = log::take_lines();
    assert!(lines.len() == 1 && lines[0].starts_with("W вход: ") && !lines[0].contains(&t) && !lines[0].contains(&hash(&t)), "{lines:?}");
    // Уровень этому отказу даёт вызывающий.
    let stamps = [Stamp { at: 7, proxy: true }];
    assert!(s.save(&stamps).is_err());
    assert!(log::take_lines().is_empty());
    // Отметка осталась в памяти: её запишет следующий вход.
    std::fs::remove_dir_all(part).unwrap();
    s.create(who("admin"), None);
    assert_eq!(file(&d)["routerFailures"], json!([{"at": 7, "proxy": true}]));
}

// След записи, оборванной на середине.
#[tokio::test(start_paused = true)]
async fn session_stale_temp_file_does_not_block_writes() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    std::fs::create_dir_all(d.join("run")).unwrap();
    std::fs::write(d.join("run/auth.json.part"), "{обрыв").unwrap();
    s.save(&[]).unwrap();
    assert_eq!(file(&d), json!({"sessions": [], "routerFailures": []}));
    assert_eq!(std::fs::read_dir(d.join("run")).unwrap().count(), 1);
}

#[tokio::test(start_paused = true)]
async fn session_count_capped_by_dropping_idlest() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let mut t = Vec::new();
    for _ in 0..64 {
        t.push(s.create(who("admin"), None));
        pass(1).await;
    }
    assert!(t.iter().all(|t| s.peek(t).is_some()));
    // Первая создана раньше всех, но к ней обращались: самая давняя теперь вторая.
    let (idle, ticket) = (lease(&s, &t[1]), s.ticket(&t[1]).unwrap());
    for t in t[2..].iter().chain([&t[0]]) {
        pass(1).await;
        s.lookup(t);
    }
    t.push(s.create(who("admin"), None));
    assert_eq!(s.peek(&t[1]), None);
    assert!(ready(pin!(idle.ended())).await);
    assert!(live(s.redeem(&ticket)).is_none());
    t.remove(1);
    assert!(t.iter().all(|t| s.peek(t).is_some()));
    assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 64);
    // Повторный вход занимает место своей прежней сессии, а не чужое.
    let last = t.pop().unwrap();
    t.push(s.create(who("admin"), Some(&last)));
    assert!(t.iter().all(|t| s.peek(t).is_some()));
}

#[tokio::test(start_paused = true)]
async fn session_restore_keeps_64_latest() {
    let d = TmpDir::new("sess");
    // Порядок в файле случаен; отметки из будущего места не занимают.
    let names: Vec<_> = (0..70).map(|i| format!("т{i}")).collect();
    let age = |i: usize| (i as u64 * 37) % 70;
    let mut seen: Vec<_> = names.iter().enumerate().map(|(i, t)| (t.as_str(), boot() - age(i))).collect();
    seen.push(("будущая", boot() + 1));
    seed(&d, &seen, json!([]));
    let s = open(&d);
    assert_eq!(s.state().live.len(), 64);
    for (i, t) in names.iter().enumerate() {
        assert_eq!(s.peek(t).is_some(), age(i) < 64, "{t}");
    }
}

// Мутация: спать до самого позднего срока → аренда ранней живёт лишние полчаса, красный.
#[tokio::test(start_paused = true)]
async fn session_each_expires_in_its_own_time() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let early = lease(&s, &s.create(who("admin"), None));
    pass(30 * 60).await;
    let late = lease(&s, &s.create(who("admin"), None));
    about(until_end(&early).await, HOUR / 2);
    about(until_end(&late).await, HOUR / 2);
}

// Ни входа, ни смены срока после старта нет: задачу никто не будит.
#[tokio::test(start_paused = true)]
async fn session_restored_expires_in_time() {
    let d = TmpDir::new("sess");
    seed(&d, &[("прежняя", boot() - 600)], json!([]));
    let s = open(&d);
    let l = lease(&s, "прежняя");
    about(until_end(&l).await, HOUR);
}

#[tokio::test(start_paused = true)]
async fn session_longer_ttl_does_not_revive_expired() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let old = s.create(who("admin"), None);
    pass(30 * 60).await;
    let t = s.create(who("root"), None);
    pass(31 * 60).await;
    // Из памяти ушла, в файле осталась; ядро падает сразу после смены срока.
    assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 2);
    s.set_ttl(2 * HOUR);
    let s = Sessions::load(path(&d), 2 * HOUR, boot).0;
    assert_eq!(s.peek(&old), None);
    assert_eq!(s.peek(&t), Some(who("root")));
    // Срок вышел, а задача истечения ещё не просыпалась: сессия и в памяти.
    s.state().live.get_mut(&hash(&t)).unwrap().seen -= 2 * HOUR;
    s.set_ttl(4 * HOUR);
    assert_eq!(s.peek(&t), None);
}

// Недописанное (tmpfs полна) место не держит.
#[tokio::test(start_paused = true)]
async fn session_failed_write_leaves_no_temp_file() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    std::fs::create_dir_all(path(&d)).unwrap();
    assert!(s.save(&[]).is_err());
    assert_eq!(std::fs::read_dir(d.join("run")).unwrap().count(), 1);
}

#[tokio::test(start_paused = true)]
async fn ticket_single_use_bound_and_short() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let (a, b) = (s.create(who("admin"), None), s.create(who("root"), None));
    assert_eq!(s.ticket("чужой"), None);
    assert!(live(s.redeem("чужой")).is_none());
    // Один раз и той сессией, которой выдан.
    let (ta, tb) = (s.ticket(&a).unwrap(), s.ticket(&b).unwrap());
    let (la, lb) = (live(s.redeem(&ta)).unwrap(), live(s.redeem(&tb)).unwrap());
    assert!(live(s.redeem(&ta)).is_none());
    // Срок.
    let (on_time, late) = (s.ticket(&a).unwrap(), s.ticket(&a).unwrap());
    pass(30).await;
    assert!(live(s.redeem(&on_time)).is_some());
    pass(1).await;
    assert!(live(s.redeem(&late)).is_none());
    // Девятый вытесняет старший — своей сессии, не чужой.
    let other = s.ticket(&b).unwrap();
    let nine: Vec<_> = (0..9).map(|_| s.ticket(&a).unwrap()).collect();
    assert!(live(s.redeem(&nine[0])).is_none());
    assert!(nine[1..].iter().all(|t| live(s.redeem(t)).is_some()));
    assert!(live(s.redeem(&other)).is_some());
    // Хранится хэш.
    let t = s.ticket(&a).unwrap();
    assert_eq!(s.state().live[&hash(&a)].tickets, [(hash(&t), Instant::now())]);
    // Сессия кончилась — билет тоже.
    s.end(&a);
    assert!(live(s.redeem(&t)).is_none());
    assert_eq!(s.ticket(&a), None);
    assert!(ready(pin!(la.ended())).await && !ready(pin!(lb.ended())).await);
}

#[tokio::test(start_paused = true)]
async fn ticket_redeem_slides_and_leases_the_session() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    pass(3590).await;
    let ticket = s.ticket(&t).unwrap();
    pass(5).await;
    let l = live(s.redeem(&ticket)).unwrap();
    pass(3590).await;
    assert!(s.peek(&t).is_some());
    s.end(&t);
    assert!(ready(pin!(l.ended())).await);
}

#[tokio::test(start_paused = true)]
async fn session_survives_restart() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let w = Who { login: "root".into(), method: Method::Entware };
    let (t, ended) = (s.create(w.clone(), None), s.create(who("admin"), None));
    s.end(&ended);
    pass(30 * 60).await;
    // Без остановки: в файле — время входа.
    assert_eq!(open(&d).peek(&t), Some(w.clone()));
    assert_eq!(open(&d).peek(&ended), None);
    // Остановка сохраняет продления, но не считается обращением.
    s.lookup(&t);
    pass(10 * 60).await;
    s.save(&[]).unwrap();
    pass(49 * 60).await;
    let s = open(&d);
    assert_eq!(s.peek(&t), Some(w));
    // Простой ядра в срок входит.
    pass(2 * 60).await;
    assert_eq!(s.peek(&t), None);
}

#[tokio::test(start_paused = true)]
async fn session_file_has_no_token() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    let ticket = s.ticket(&t).unwrap();
    s.save(&[]).unwrap();
    let text = std::fs::read_to_string(path(&d)).unwrap();
    for secret in [&t, &ticket] {
        assert_eq!(secret.len(), 64);
        for i in 0..=64 - 16 {
            assert!(!text.contains(&secret[i..i + 16]), "{text}");
        }
    }
    assert_eq!(file(&d), json!({"sessions": [{"id": hash(&t), "login": "admin", "method": "router", "seen": boot()}], "routerFailures": []}));
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode(&path(&d)), mode(&d.join("run"))), (0o600, 0o700));
}

fn seed(d: &Path, sessions: &[(&str, u64)], stamps: Value) {
    let sessions: Vec<_> = sessions.iter().map(|(t, seen)| json!({"id": hash(t), "login": "admin", "method": "router", "seen": seen})).collect();
    std::fs::create_dir_all(d.join("run")).unwrap();
    std::fs::write(path(d), json!({"sessions": sessions, "routerFailures": stamps}).to_string()).unwrap();
}

#[tokio::test(start_paused = true)]
async fn session_restore_drops_expired_and_future() {
    let d = TmpDir::new("sess");
    let now = boot();
    seed(&d, &[("свежая", now - 3599), ("старая", now - 3600), ("будущая", now + 1)], json!([{"at": now, "proxy": false}, {"at": now + 1, "proxy": true}]));
    let (s, stamps) = Sessions::load(path(&d), HOUR, boot);
    assert_eq!(stamps, [Stamp { at: now, proxy: false }]);
    assert!(s.peek("свежая").is_some());
    assert_eq!(s.state().live.len(), 1);
    s.save(&stamps).unwrap();
    assert_eq!(file(&d)["sessions"].as_array().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn session_unreadable_file_is_empty_state() {
    let d = TmpDir::new("sess");
    // Файла нет — первая загрузка, говорить не о чем.
    log::take_lines();
    assert!(open(&d).state().live.is_empty());
    assert!(log::take_lines().is_empty());
    std::fs::create_dir_all(d.join("run")).unwrap();
    for text in ["{не json", r#"{"sessions": "deadbeef", "routerFailures": []}"#] {
        std::fs::write(path(&d), text).unwrap();
        let ino = std::fs::metadata(path(&d)).unwrap().ino();
        let (s, stamps) = Sessions::load(path(&d), HOUR, boot);
        assert!(s.state().live.is_empty() && stamps.is_empty());
        let lines = log::take_lines();
        // Значения из файла в журнал не идут.
        assert!(lines.len() == 1 && lines[0].starts_with("W вход: ") && !lines[0].contains("deadbeef"), "{lines:?}");
        assert_eq!(std::fs::read_to_string(path(&d)).unwrap(), text);
        assert_eq!(std::fs::metadata(path(&d)).unwrap().ino(), ino);
        assert_eq!(std::fs::read_dir(d.join("run")).unwrap().count(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn session_lookup_writes_nothing() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    let gone = s.create(who("admin"), None);
    let look = || {
        let m = std::fs::metadata(path(&d)).unwrap();
        (m.ino(), m.mtime(), m.mtime_nsec(), std::fs::read(path(&d)).unwrap())
    };
    let before = look();
    for _ in 0..100 {
        pass(60).await;
        lease(&s, &t).touch();
        s.peek(&t);
        s.redeem(&s.ticket(&t).unwrap());
        s.end("чужой");
    }
    assert_eq!(s.peek(&gone), None);
    assert_eq!(look(), before);
}

// Файл общий: вход и выход пишут его целиком, а отметки роутера ведёт ограничитель.
#[tokio::test(start_paused = true)]
async fn session_writes_keep_router_failures() {
    let d = TmpDir::new("sess");
    let old = json!([{"at": boot() - 5, "proxy": true}]);
    seed(&d, &[], old.clone());
    let s = open(&d);
    let t = s.create(who("admin"), None);
    assert_eq!(file(&d)["routerFailures"], old);
    s.save(&[Stamp { at: 42, proxy: false }]).unwrap();
    s.end(&t);
    assert_eq!(file(&d), json!({"sessions": [], "routerFailures": [{"at": 42, "proxy": false}]}));
}

#[tokio::test(start_paused = true)]
async fn session_key_leases_end_on_rotate() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    let t = s.create(who("admin"), None);
    let (key, session) = (s.key_lease(), lease(&s, &t));
    assert!(!ready(pin!(key.ended())).await);
    // Продлевать нечего.
    key.touch();
    s.rotate_key();
    assert!(ready(pin!(key.ended())).await);
    assert!(!ready(pin!(session.ended())).await);
    assert!(!ready(pin!(s.key_lease().ended())).await);
}

// Задача истечения сессий не держит. Мутация: сильная ссылка в задаче → красный.
#[tokio::test(start_paused = true)]
async fn session_state_dropped_with_last_handle() {
    let d = TmpDir::new("sess");
    let s = open(&d);
    s.create(who("admin"), None);
    yield_now().await;
    let state = Arc::downgrade(&s.0);
    drop(s);
    assert!(state.upgrade().is_none());
}
