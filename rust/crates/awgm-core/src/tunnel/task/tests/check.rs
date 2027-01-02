//! Проверка туннеля (pingcheck B2–B6).

use super::*;
use super::stale::peer_edit;
use super::observe::now_unix;
use super::observe::peer;
use super::threshold::RENEW;
use super::refusals::child_with;
use super::threshold::moved;
use super::reroute::live;

// --- Проверка туннеля (pingcheck B2–B6) ---

use crate::tunnel::checks::Transition;
use crate::tunnel::probe::FakeProbe;
use awgm_proto::check::{CheckEdit, CheckMethod, CheckProbe, CheckSettings, CheckState, TunnelCheck};

pub(super) const NO_LINK: Option<CheckCause> = Some(CheckCause::NoLink);

pub(super) fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

impl Fx {
    /// Пробы — подставные; карта знает интерфейсы, список ради проверки не нужен. До `go`.
    pub(super) async fn fake_probe(&mut self) -> Arc<FakeProbe> {
        let p = Arc::new(FakeProbe::default());
        self.w.probe = p.clone();
        self.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
        p
    }

    pub(super) fn check(&self) -> TunnelCheck {
        self.w.checks.view(&self.id).expect("состояния проверки нет").1
    }

    pub(super) fn log(&self) -> Vec<LogEntry> {
        self.w.checks.log(Some(&self.id.clone().into()), 0, usize::MAX).0
    }

    /// Прошло `n` секунд, всё накопившееся разобрано.
    pub(super) async fn pass(&self, n: u64) {
        tokio::time::sleep(secs(n)).await;
        self.sync().await;
    }

    pub(super) fn new_endpoint(&self) -> record::TunnelEdit {
        peer_edit(&self.t(), |p| p.endpoint = "192.0.2.9:51820".into())
    }
}

pub(super) fn check_edit(e: CheckEdit) -> record::TunnelEdit {
    record::TunnelEdit { check: Some(e), ..record::TunnelEdit::default() }
}

pub(super) fn dev_of(be: Be) -> Option<&'static str> {
    (be == Be::K).then_some("amneziawg")
}

/// Поднятый туннель принят, первая проба — в полёте.
pub(super) async fn probed(be: Be, after: u64, cause: Option<CheckCause>) -> (Fx, Arc<FakeProbe>) {
    probed_with(be, after, cause, |_| {}).await
}

pub(super) async fn probed_with(be: Be, after: u64, cause: Option<CheckCause>, edit: impl FnOnce(&mut TunnelCreate)) -> (Fx, Arc<FakeProbe>) {
    let mut x = fx(be, "running", dev_of(be), edit).await;
    let p = x.fake_probe().await;
    p.answer(secs(after), cause);
    x.adopted().await;
    assert_eq!(p.count(), 1);
    (x, p)
}

// B5. Мутация: срок следующей — от конца пробы → 0, 52, 104, красный.
#[tokio::test(start_paused = true)]
async fn probe_starts_at_once_then_by_period() {
    let (x, p) = probed(Be::K, 7, None).await;
    x.pass(100).await;
    let runs = p.runs();
    let at: Vec<u64> = runs.iter().map(|(t, _)| (*t - runs[0].0).as_secs()).collect();
    assert_eq!(at, [0, 45, 90]);
    let s = &runs[0].1;
    assert_eq!((s.iface.as_str(), s.method), ("opkgtun3", CheckMethod::Http));
    let c = x.check();
    assert_eq!((c.state, c.last.unwrap().latency_ms), (CheckState::Ok, Some(40)));
}

// Журнал приложения (system B1). Мутация: состояние «до» снято после счёта → красный.
#[tokio::test(start_paused = true)]
async fn link_changes_reach_the_app_journal() {
    let (x, p) = probed(Be::K, 1, None).await;
    crate::log::take_lines();
    x.pass(2).await;
    p.answer(secs(1), NO_LINK);
    x.pass(45).await;
    let told: Vec<_> = crate::log::take_lines().into_iter().filter(|l| l.contains("связ")).collect();
    let id = &x.id;
    assert!(matches!(&told[..], [ok, bad] if *ok == format!("I туннель {id}: связь есть") && bad.starts_with(&format!("W туннель {id}: проверка связи не прошла, попытка 1 из 3"))), "{told:?}");
}

// B3. Интерфейс поднят не нами. Мутация: условие без `enabled` → красный.
#[tokio::test(start_paused = true)]
async fn disabled_tunnel_not_probed() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let p = x.fake_probe().await;
    x.intent(false).await;
    x.go();
    x.ev(Event::World);
    x.pass(100).await;
    assert_eq!((p.count(), x.check().state), (0, CheckState::Paused));
    x.intent(true).await;
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(p.count(), 1);
}

// B3. Мутация: условие без `check.enabled` → красный.
#[tokio::test(start_paused = true)]
async fn check_off_not_probed() {
    let mut x = fx(Be::N, "running", None, |c| c.check = Some(CheckEdit { enabled: Some(false), ..CheckEdit::default() })).await;
    let p = x.fake_probe().await;
    x.adopted().await;
    x.pass(100).await;
    x.ev(Event::CheckNow);
    x.sync().await;
    assert_eq!((p.count(), x.check().state, x.log()), (0, CheckState::Off, vec![]));
    // Включили — проба сразу; выключили посреди неё — брошена.
    x.edit(check_edit(CheckEdit { enabled: Some(true), ..CheckEdit::default() })).await;
    assert_eq!((p.count(), p.live(), x.check().state), (1, 1, CheckState::Waiting));
    x.edit(check_edit(CheckEdit { enabled: Some(false), ..CheckEdit::default() })).await;
    until(|| p.live() == 0).await;
    assert_eq!(x.check().state, CheckState::Off);
}

// B4. Мутация: `sync_check` без `admin_up` → проба живёт, красный.
#[tokio::test(start_paused = true)]
async fn iface_down_pauses() {
    for be in [Be::K, Be::N] {
        let (x, p) = probed(be, 0, None).await;
        x.pass(1).await;
        p.hang();
        x.pass(45).await;
        assert_eq!((p.count(), p.live(), x.check().state), (2, 1, CheckState::Ok), "{be:?}");
        x.disabled_burst().await;
        // Сразу, а не когда выключение не нами дойдёт до намерения записи.
        assert_eq!((x.t().enabled(), x.check().state), (true, CheckState::Paused), "{be:?}");
        until(|| p.live() == 0).await;
        x.pass(100).await;
        assert_eq!((p.count(), x.check().state), (2, CheckState::Paused), "{be:?}");
        let log = x.log();
        assert_eq!(log.last().unwrap().transition, Some(Transition::Paused), "{be:?}: {log:?}");
        assert_eq!(log.len(), 2, "{be:?}: {log:?}");
    }
}

// B4. Мутация: первая проба после паузы — через период → красный.
#[tokio::test(start_paused = true)]
async fn iface_up_resumes_with_immediate_probe() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    let p = x.fake_probe().await;
    p.answer(Duration::ZERO, None);
    x.converge().await;
    assert_eq!(p.count(), 1);
    x.pass(1).await;
    x.disabled_burst().await;
    let paused = p.count();
    x.hooks(Be::N.burst(11..=18, 110..=113), true).await;
    assert_eq!(p.count(), paused + 1);
    x.pass(1).await;
    let log = x.log();
    assert_eq!(log.last().unwrap().transition, Some(Transition::Resumed), "{log:?}");
    assert_eq!(x.check().state, CheckState::Ok);
}

// B6, П2. Мутация: `check_edited` без сравнения `peer` → второй пробы нет, красный.
#[tokio::test(start_paused = true)]
async fn endpoint_edit_restarts_probe() {
    for be in [Be::K, Be::N] {
        let (x, p) = probed(be, 20, NO_LINK).await;
        p.answer(secs(1), None);
        x.edit(x.new_endpoint()).await;
        if be == Be::K {
            // Правка у kernel — холодный старт: интерфейс поднят, когда об этом скажет хук.
            assert_eq!(x.check().state, CheckState::Paused);
            x.hooks(be.burst(11..=11, 110..=110), true).await;
        }
        assert_eq!((p.count(), x.check().state), (2, CheckState::Waiting), "{be:?}");
        x.pass(30).await;
        let log = x.log();
        assert!(log.iter().all(|e| e.cause.is_none()), "{be:?}: {log:?}");
        assert!(log.last().is_some_and(|e| e.ok && e.server_changed), "{be:?}: {log:?}");
    }
}

// П2: итог пробы ждёт в канале, пока идёт шаг, а за шагом в очереди — смена сервера: итог —
// о прежнем, в счёт не идёт. Мутация: итог любого поколения засчитан → провал в журнале, красный.
#[tokio::test(start_paused = true)]
async fn late_answer_of_old_server_dropped() {
    let (x, p) = probed(Be::N, 5, NO_LINK).await;
    x.f.rule("description", Reply::Delay(secs(10), Box::new(Reply::Ok)));
    for e in [x.rename(), x.new_endpoint()] {
        let old = x.t();
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        x.ev(Event::Edited(Box::new(old)));
    }
    p.hang();
    x.sync().await;
    assert!(x.posts().iter().any(|v| v.to_string().contains("renamed")), "{:?}", x.posts());
    x.pass(1).await;
    assert_eq!((p.count(), x.log(), x.check().state), (2, vec![], CheckState::Waiting));
}

// Р14 и П2: правка kernel ждёт DNS — туннель на прежнем сервере, и его ответы новому не засчитаны: проверка
// на паузе, пока холодный старт не прошёл. Мутация: проба идёт и у ждущей правки → красный.
#[tokio::test(start_paused = true)]
async fn waiting_edit_is_not_probed() {
    let mut x = fx(Be::K, "running", dev_of(Be::K), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.5"));
    let p = x.fake_probe().await;
    p.answer(Duration::ZERO, None);
    x.adopted().await;
    x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
    dns.set(Err("нет ответа"));
    x.pass(1).await;
    assert_eq!(x.check().state, CheckState::Ok);
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.edit(x.new_server()).await;
    assert!(x.t().restart_pending());
    let (was, rows) = (p.count(), x.log().len());
    x.pass(100).await;
    assert_eq!((p.count(), x.check().state), (was, CheckState::Paused));
    assert!(x.log()[rows..].iter().all(|e| !e.ok && !e.server_changed), "{:?}", x.log());
    dns.set(Ok("192.0.2.77"));
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert!(!x.t().restart_pending(), "{:?}", x.reason());
    x.hooks(Be::K.burst(11..=11, 110..=110), true).await;
    x.pass(1).await;
    assert!(p.count() > was);
    assert_eq!(x.check().state, CheckState::Ok);
    assert!(x.log().last().is_some_and(|e| e.ok && e.server_changed), "{:?}", x.log());
}

// П2: правка уже в хранилище, а её событие ещё не в очереди (`edit_body`): итог — о прежнем сервере.
// Мутация: счёт без сверки записи → лечение и `failed`, красный.
#[tokio::test(start_paused = true)]
async fn edit_stored_before_event_drops_answer() {
    for be in [Be::K, Be::N] {
        let period = check_edit(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() });
        let (x, _p) = probed(be, 10, NO_LINK).await;
        for e in [x.new_endpoint(), x.new_mtu(), period] {
            let (mut x, p) = probed(be, 10, NO_LINK).await;
            // Два провала засчитаны, третья проба летит.
            x.pass(95).await;
            assert_eq!((p.count(), p.live(), x.check().fails), (3, 1, 2), "{be:?}");
            let old = x.t();
            x.owned(move |d, id| record::edit(d, id, e, None)).await;
            x.pass(10).await;
            assert_eq!((x.check_events(), x.log().len(), x.check().fails), (vec![], 2, 2), "{be:?}");
            assert_eq!((x.lines(), x.posts()), (vec![], vec![]), "{be:?}");
            x.ev(Event::Edited(Box::new(old)));
            x.sync().await;
            let c = x.check();
            assert_eq!((c.fails, c.last), (0, None), "{be:?}");
        }
    }
}

// То же, а правка или выключение легли, пока шло лечение. Мутации: без сверки после него → `failed`;
// счёт не возвращён → `recovered` от нового сервера без `failed`, красный.
#[tokio::test(start_paused = true)]
async fn edit_stored_during_repair_withholds_failed() {
    for off in [true, false] {
        let (mut x, p, _dns) = moved(Be::N).await;
        x.f.rule("192.0.2.77", Reply::Delay(secs(10), Box::new(Reply::Ok)));
        // Третья проба кончилась на 91-й секунде, лечение — до 101-й.
        tokio::time::sleep(secs(95)).await;
        assert_eq!((x.posts().len(), x.check().fails), (1, 2), "{:?}", x.posts());
        let (old, e) = (x.t(), x.new_endpoint());
        x.owned(move |d, id| if off { record::set_enabled(d, id, false) } else { record::edit(d, id, e, None) }).await;
        x.pass(10).await;
        assert_eq!((x.check_events(), x.log().iter().filter(|e| e.transition == Some(Transition::Failed)).count()), (vec![], 0));
        if off {
            continue;
        }
        p.answer(secs(1), None);
        x.ev(Event::Edited(Box::new(old)));
        x.pass(5).await;
        assert_eq!((x.check_events(), x.check().state), (vec![], CheckState::Ok));
        assert!(x.log().last().is_some_and(|e| e.ok && e.server_changed), "{:?}", x.log());
    }
}

// Туннель опущен — последняя проба не о нём, и после правки тоже. Мутация: `pause` пробу оставляет → красный.
#[tokio::test(start_paused = true)]
async fn lowered_iface_forgets_last_answer() {
    let (x, _p) = probed(Be::K, 1, NO_LINK).await;
    x.pass(5).await;
    assert!(x.check().last.is_some());
    x.disabled_burst().await;
    assert_eq!((x.check().state, x.check().last), (CheckState::Paused, None));
    x.edit(x.new_endpoint()).await;
    assert_eq!((x.check().state, x.check().last), (CheckState::Paused, None));
}

// Мутации: `check` в сравнении `kernel_edit` вместе со снятием обхода в `handle`; один снятый обход
// (у лежащего правка повторяет шаг) → красный.
#[tokio::test(start_paused = true)]
async fn check_only_edit_sends_nothing() {
    let period = |n| check_edit(CheckEdit { interval_sec: Some(n), ..CheckEdit::default() });
    for be in [Be::K, Be::N] {
        let (x, p) = probed(be, 0, None).await;
        x.edit(period(60)).await;
        assert_eq!((x.posts(), x.lines()), (vec![], vec![]), "{be:?}");
        assert!(!x.t().stale(), "{be:?}");
        assert_eq!((p.count(), x.check().settings.interval_sec), (2, 60), "{be:?}");
        // Лежит с причиной, которую снимает правка.
        let mut x = fx(be, "disabled", None, |_| {}).await;
        x.f.rule("\"up\":true", Reply::Status("busy"));
        x.go();
        x.ev(Event::Enable);
        x.sync().await;
        assert!(matches!(x.reason(), Some(Reason::Rejected(_))), "{be:?}: {:?}", x.reason());
        let before = x.sent();
        x.edit(period(60)).await;
        assert_eq!(x.sent(), before, "{be:?}");
    }
}

// Первая удача из `down` — `tunnel.changed`: состояние то же, но связь через туннель уже есть, и модуль
// не ждёт второй. Провал после неё и другая причина — тоже: модуль говорит о связи по последней пробе.
// Рядовая проба, удачная или нет, события не даёт. Мутации: без `turned` → 0 вместо 1; только удача или
// только `ok` без причины → 0 на сорвавшейся; событие на каждую пробу → не 0 в конце; красный.
#[tokio::test(start_paused = true)]
async fn first_success_in_down_is_announced() {
    let (mut x, p) = probed(Be::N, 1, Some(CheckCause::NotWarp)).await;
    x.pass(95).await;
    assert_eq!(x.check().state, CheckState::Down);
    p.answer(secs(1), None);
    x.changes();
    x.pass(45).await;
    assert_eq!((x.check().state, x.changes()), (CheckState::Down, 1));
    // Порог по умолчанию — 3: до него своих событий у провалов нет.
    for (cause, count) in [(Some(CheckCause::NotWarp), 1), (Some(CheckCause::SkippedPlace), 1), (None, 1)] {
        p.answer(secs(1), cause);
        x.pass(45).await;
        assert_eq!((x.check().state, x.changes()), (CheckState::Down, count), "{cause:?}");
    }
    x.pass(45).await;
    assert_eq!(x.check().state, CheckState::Ok);
    x.changes();
    x.pass(90).await;
    assert_eq!((x.check().state, x.changes()), (CheckState::Ok, 0));
}

// П4. Мутация: `path_ok = true` → `down`, красный.
#[tokio::test(start_paused = true)]
async fn fail_without_wan_not_counted() {
    let (x, p) = probed(Be::N, 1, NO_LINK).await;
    x.no_wan();
    x.pass(150).await;
    assert_eq!(p.count(), 4);
    let log = x.log();
    // Пауза записана один раз, счёта в ней нет.
    assert_eq!((x.check().state, x.check().fails, log.len()), (CheckState::Paused, 0, 1), "{log:?}");
    assert_eq!((log[0].cause, log[0].transition), (NO_LINK, Some(Transition::Paused)));
    // WAN вернулся — счёт пошёл.
    x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("eth3".into()));
    x.pass(45).await;
    assert_eq!((x.check().state, x.check().fails), (CheckState::Waiting, 1));
}

pub(super) fn parent_check(cause: Option<CheckCause>) -> TunnelCheck {
    let last = CheckProbe { at: 1, ok: cause.is_none(), latency_ms: None, colo: String::new(), loc: String::new(), cause, error: String::new() };
    let state = if cause.is_none() { CheckState::Ok } else { CheckState::Failing };
    TunnelCheck { settings: CheckSettings::default(), state, fails: 0, slow: false, failing_since: None, target: String::new(), last: Some(last), holds: vec![] }
}

// П4. Мутации: у родителя смотреть только на интерфейс → `failed` в первом случае; родитель здоров без
// своего WAN → в последнем, красный.
#[tokio::test(start_paused = true)]
async fn fail_with_dead_parent_not_counted() {
    let parent: TunnelId = PARENT.parse().unwrap();
    for (parent_conf, cause, wan, want) in [
        ("running", NO_LINK, true, CheckState::Paused),
        ("running", None, true, CheckState::Down),
        // Выход родителя не в том месте, но трафик через него идёт.
        ("running", Some(CheckCause::SkippedPlace), true, CheckState::Down),
        ("disabled", None, true, CheckState::Paused),
        ("running", None, false, CheckState::Paused),
    ] {
        let case = format!("{parent_conf} {cause:?} {wan}");
        let mut x = child_with(&parent, parent_conf, "running", Some("amneziawg")).await;
        let p = x.fake_probe().await;
        p.answer(secs(1), NO_LINK);
        x.w.checks.set(&parent, x.t().probe(), parent_check(cause));
        if !wan {
            x.no_wan();
        }
        // Задача `child_with` держит прежний мир — новая с подставной пробой.
        x.go();
        x.ev(Event::World);
        x.pass(100).await;
        assert_eq!((p.count(), x.check().state), (3, want), "{case}");
    }
}

// П6. Мутация: `load.changed()` на каждый итог → красный.
#[tokio::test(start_paused = true)]
async fn routine_success_is_silent() {
    let (mut x, p) = probed(Be::N, 1, None).await;
    x.changes();
    tokio::time::sleep(secs(10)).await;
    assert_eq!(x.changes(), 1, "waiting → ok");
    // Своё окно приёма позади: его проба — тоже работа задачи.
    tokio::time::sleep(secs(90)).await;
    x.changes();
    tokio::time::sleep(secs(450)).await;
    assert_eq!((p.count(), x.log().len()), (13, 13));
    assert_eq!(x.changes(), 0);
    // Первый провал — смена состояния, второй — рядовой, третий — порог.
    p.answer(secs(1), NO_LINK);
    for want in [1, 0, 1] {
        tokio::time::sleep(secs(45)).await;
        assert_eq!(x.changes(), want);
    }
}

// B2, B11. Файл заменяется записью целиком: тот же inode — записи не было. Адресов у имени два, порядок
// каждый раз другой. Мутации: первый адрес ответа вместо прежнего → `core.json` переписан, у nativewg —
// POST; прежний адрес перенацеливает и nativewg → POST, красный.
#[tokio::test(start_paused = true)]
async fn probes_write_no_flash() {
    use std::os::unix::fs::MetadataExt;
    for be in [Be::K, Be::N] {
        let mut x = fx(be, "running", dev_of(be), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set_all(&["192.0.2.1", "192.0.2.7"]);
        let p = x.fake_probe().await;
        p.answer(secs(1), NO_LINK);
        x.adopted().await;
        let core = x._d.join("core.json");
        let stat = || std::fs::metadata(&core).map(|m| (m.ino(), m.mtime_nsec(), m.len())).unwrap();
        let (before, asked) = (stat(), dns.calls.load(Ordering::SeqCst));
        x.pass(45 * 99 + 10).await;
        assert_eq!((p.count(), x.check().fails), (100, 100), "{be:?}");
        assert_eq!(dns.calls.load(Ordering::SeqCst) - asked, 33, "{be:?}");
        assert_eq!((stat(), x.posts()), (before, vec![]), "{be:?}");
        // Маршрут ставится заново, но тот же; kernel — и адрес.
        let ip = x.mem().endpoint.unwrap().ip();
        let lines = x.lines();
        let mut cmds = vec![format!("route get {ip} "), format!("route replace {ip}/32 ")];
        if be == Be::K {
            cmds.extend([format!("endpoint {ip}:51820"), RENEW.into()]);
        }
        for cmd in &cmds {
            assert_eq!(lines.iter().filter(|l| l.contains(cmd)).count(), 33, "{be:?} {cmd}: {lines:?}");
        }
        assert_eq!(lines.len(), 33 * cmds.len(), "{be:?}: {lines:?}");
    }
}

// B2. Мутация: `counted` считает `CheckNow` → `tunnel.changed`, красный.
#[tokio::test(start_paused = true)]
async fn probe_not_busy() {
    let (mut x, p) = probed(Be::K, 7, None).await;
    x.wg.set("opkgtun3", vec![peer(Some(now_unix()), 1, 1)]);
    assert_eq!((x.mem().busy, x.observed().await), (false, State::Running));
    x.changes();
    x.ev(Event::CheckNow);
    assert!(!x.mem().busy);
    x.sync().await;
    assert_eq!((p.live(), x.changes(), x.observed().await), (1, 0, State::Running));
}

// B20. Мутация: `CheckNow` без условия «проба не в полёте» → вторая проба, красный.
#[tokio::test(start_paused = true)]
async fn check_now_skips_probe_in_flight() {
    let (x, p) = probed(Be::N, 7, None).await;
    x.ev(Event::CheckNow);
    x.sync().await;
    assert_eq!(p.count(), 1);
    x.pass(10).await;
    let asked = Instant::now();
    x.ev(Event::CheckNow);
    x.pass(100).await;
    // Внеочередная идёт в счёт, и период — от неё.
    let at: Vec<u64> = p.runs().iter().skip(1).map(|(t, _)| (*t - asked).as_secs()).collect();
    assert_eq!((at, x.log().len()), (vec![0, 45, 90], 4));
}

// B20: туннель не работает — запись без пробы и счёта, как и состояние.
#[tokio::test(start_paused = true)]
async fn check_now_of_lowered_iface_logged_as_skipped() {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    let p = x.fake_probe().await;
    x.go();
    x.ev(Event::CheckNow);
    x.sync().await;
    let log = x.log();
    assert_eq!((p.count(), log.len(), x.check().state), (0, 1, CheckState::Paused));
    assert_eq!((log[0].error.as_str(), log[0].transition, log[0].threshold), ("пропущено: проверка сейчас не идёт", None, 0));
}
