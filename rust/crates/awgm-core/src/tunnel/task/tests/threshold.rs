//! Порог проверки и лечение (pingcheck B11, B13, B17).

use super::*;
use crate::tunnel::checks::Transition;
use crate::tunnel::probe::FakeProbe;
use awgm_proto::check::{CheckEdit, CheckState};
use super::check::check_edit;
use super::observe::now_unix;
use super::observe::peer;
use super::check::probed;
use super::check::NO_LINK;
use super::check::secs;
use super::check::dev_of;
use super::reroute::SwapDns;

// --- Порог (pingcheck B11, B13, B17) ---

pub(super) const RENEW: &str = "listen-port 0";

impl Fx {
    /// События модулям, уже отправленные задачей.
    pub(super) fn check_events(&mut self) -> Vec<CheckEvent> {
        let rx = self.notices.as_mut().unwrap();
        std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|n| if let Notice::Check(_, CoreEvent::TunnelCheck { state, .. }) = n { Some(state) } else { None }).collect()
    }

    fn renewed(&self) -> usize {
        self.lines().iter().filter(|l| l.contains(RENEW)).count()
    }
}

/// Принятый туннель без связи, чьё имя уже ведёт на другой адрес.
pub(super) async fn moved(be: Be) -> (Fx, Arc<FakeProbe>, Arc<SwapDns>) {
    let mut x = fx(be, "running", dev_of(be), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.1"));
    let p = x.fake_probe().await;
    p.answer(secs(1), NO_LINK);
    x.adopted().await;
    dns.set(Ok("192.0.2.77"));
    (x, p, dns)
}

// Мутация: порог без перерезолва → прежний адрес, красный.
#[tokio::test(start_paused = true)]
async fn threshold_reresolves_domain_endpoint() {
    for be in [Be::K, Be::N] {
        let (x, p, dns) = moved(be).await;
        // Два провала — порога нет, имя не спрашивается.
        let asked = dns.calls.load(Ordering::SeqCst);
        x.pass(50).await;
        assert_eq!((p.count(), dns.calls.load(Ordering::SeqCst)), (2, asked), "{be:?}");
        x.pass(50).await;
        assert_eq!((p.count(), x.check().state), (3, CheckState::Down), "{be:?}");
        assert_eq!(x.mem().endpoint, Some("192.0.2.77:51820".parse().unwrap()), "{be:?}");
        let sent = format!("{:?}{:?}", x.lines(), x.posts());
        assert!(sent.contains("192.0.2.77"), "{be:?}: {sent}");
        // Интерфейс не опускался, причины нет.
        assert_eq!((x.ups(), x.reason()), (vec![], None), "{be:?}");
        assert!(!sent.contains("link del"), "{be:?}: {sent}");
    }
}

// У nativewg порт ведёт NDMS. Мутация: порт — любому бэкенду → красный.
#[tokio::test(start_paused = true)]
async fn threshold_renews_kernel_port_only() {
    for (be, want) in [(Be::K, 1), (Be::N, 0)] {
        let (mut x, _p) = probed(be, 1, NO_LINK).await;
        x.pass(100).await;
        assert_eq!((x.renewed(), x.check_events()), (want, vec![CheckEvent::Failed]), "{be:?}: {:?}", x.lines());
    }
    // Устройства не стало, а хука ещё нет: это опущенный интерфейс, а не порог.
    let (mut x, _p) = probed(Be::K, 1, NO_LINK).await;
    x.pass(50).await;
    std::fs::remove_dir_all(x.w.sysfs.join(Be::K.kernel())).unwrap();
    x.pass(100).await;
    assert_eq!((x.lines(), x.check_events(), x.check().state), (vec![], vec![], CheckState::Paused));
}

// П5: связь есть — чинить нечего. Мутация: лечение без условия на причину → красный.
#[tokio::test(start_paused = true)]
async fn skipped_place_has_no_repair() {
    for cause in [CheckCause::SkippedPlace, CheckCause::NotWarp] {
        let (mut x, _p) = probed(Be::K, 1, Some(cause)).await;
        x.pass(100).await;
        assert_eq!((x.check_events(), x.check().state), (vec![CheckEvent::Failed], CheckState::Down), "{cause:?}");
        assert_eq!((x.lines(), x.posts()), (vec![], vec![]), "{cause:?}");
    }
}

// B13. Мутация: лечение один раз на переход в `down` → красный.
#[tokio::test(start_paused = true)]
async fn repair_repeats_every_series() {
    let (mut x, p) = probed(Be::K, 1, NO_LINK).await;
    x.pass(45 * 5 + 10).await;
    assert_eq!((p.count(), x.renewed()), (6, 2), "{:?}", x.lines());
    assert_eq!(x.check_events(), [CheckEvent::Failed; 2]);
    // Восстановление — событие без команд.
    p.answer(secs(1), None);
    x.pass(90).await;
    assert_eq!((x.renewed(), x.check_events()), (2, vec![CheckEvent::Recovered]));
}

// Строка маршрута пропала (её снесли, запись о ней цела), адрес сервера прежний: лечение ставит её, а живую
// заменяет — не снимает. Мутации: kernel на прежнем адресе без команд; строка снимается перед постановкой →
// красный.
#[tokio::test(start_paused = true)]
async fn repair_restores_missing_route() {
    let (x, _p) = probed(Be::K, 1, NO_LINK).await;
    let route = x.t().endpoint_route().cloned();
    assert!(route.is_some());
    x.pass(95).await;
    let lines = x.lines();
    let want = ["endpoint 192.0.2.1:51820", "route get 192.0.2.1 ", "route replace 192.0.2.1/32 ", RENEW];
    assert_eq!(lines.len(), want.len(), "{lines:?}");
    assert!(lines.iter().zip(want).all(|(l, w)| l.contains(w)), "{lines:?}");
    assert_eq!((x.t().endpoint_route().cloned(), x.reason()), (route, None));
}

// Причина отказа лечения уходит вместе с `recovered`: туннель работает. Мутации: не снимать; вторая серия с
// той же причиной считается чужой → `error`, красный.
#[tokio::test(start_paused = true)]
async fn recovered_clears_repair_reason() {
    for series in [1, 2] {
        let (mut x, p) = probed(Be::K, 1, NO_LINK).await;
        x.rec.rule("route replace", Run::Fail);
        x.pass(45 * (3 * series - 1) + 5).await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        x.wg.set("opkgtun3", vec![peer(Some(now_unix()), 1, 1)]);
        assert!(matches!(x.observed().await, State::Error(_)));
        p.answer(secs(1), None);
        x.pass(45).await;
        assert!(x.reason().is_some(), "первый успех из двух");
        x.changes();
        tokio::time::sleep(secs(45)).await;
        assert_eq!((x.reason(), x.observed().await), (None, State::Running), "{series}");
        let last = std::iter::from_fn(|| x.notices.as_mut().unwrap().try_recv().ok()).collect::<Vec<_>>();
        let at = |f: fn(&Notice) -> bool| last.iter().position(f);
        let changed = at(|n| matches!(n, Notice::Changed(_)));
        assert!(changed.is_some() && changed < at(|n| matches!(n, Notice::Check(_, CoreEvent::TunnelCheck { state: CheckEvent::Recovered, .. }))), "{series}");
    }
}

// Чужая причина `recovered` переживает: отказ поднятия — с тем же текстом, что у лечения, и перекрытый им;
// WAN — поставленная после лечения. Мутации: снимать любую; `set_reason` не забывает о лечении → красный.
#[tokio::test(start_paused = true)]
async fn recovered_keeps_foreign_reason() {
    for repair_fails_at in ["route replace", "endpoint"] {
        let mut x = fx(Be::K, "running", dev_of(Be::K), |_| {}).await;
        x.rec.rule("route replace", Run::Fail);
        x.rec.rule(repair_fails_at, Run::Fail);
        let p = x.fake_probe().await;
        p.answer(secs(1), NO_LINK);
        x.go();
        x.ev(Event::Boot);
        x.sync().await;
        let start = x.reason();
        assert!(matches!(start, Some(Reason::Kernel(_))), "{start:?}");
        x.pass(95).await;
        assert_eq!(x.reason() == start, repair_fails_at == "route replace", "{:?}", x.reason());
        p.answer(secs(1), None);
        x.pass(90).await;
        assert_eq!((x.check_events(), x.reason()), (vec![CheckEvent::Failed, CheckEvent::Recovered], start), "{repair_fails_at}");
    }

    let mut x = fx(Be::K, "running", dev_of(Be::K), |c| c.wan = WanRef::Iface("PPPoE0".into())).await;
    let p = x.fake_probe().await;
    p.answer(secs(1), NO_LINK);
    x.adopted().await;
    x.rec.rule("route replace", Run::Fail);
    x.pass(95).await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    x.no_wan();
    x.ev(Event::Wan(WanChange::Down("PPPoE0".into())));
    p.answer(secs(1), None);
    x.pass(90).await;
    assert_eq!((x.check_events(), x.reason()), (vec![CheckEvent::Failed, CheckEvent::Recovered], Some(Reason::WanDown)));
}

// Отказ поднятия, перекрытый лечением, снят удачным стартом: возвращать нечего. Мутация: `started` не
// забывает о лечении → отказ поднятия у работающего, красный.
#[tokio::test(start_paused = true)]
async fn recovered_after_restart_brings_no_old_reason() {
    let mut x = fx(Be::K, "running", dev_of(Be::K), |_| {}).await;
    x.rec.rule("route replace", Run::Fail);
    x.rec.rule("endpoint", Run::Fail);
    let p = x.fake_probe().await;
    p.answer(secs(1), NO_LINK);
    x.go();
    x.ev(Event::Boot);
    x.sync().await;
    let start = x.reason();
    x.pass(95).await;
    assert!(start.is_some() && x.reason().is_some() && x.reason() != start, "{start:?} {:?}", x.reason());
    x.rec.unrule("route replace");
    x.rec.unrule("endpoint");
    x.ev(Event::Wan(WanChange::Up("PPPoE0".into())));
    x.sync().await;
    assert_eq!(x.reason(), None);
    p.answer(secs(1), None);
    x.pass(90).await;
    assert_eq!((x.check_events(), x.reason()), (vec![CheckEvent::Failed, CheckEvent::Recovered], None));
}

// Выключенная проверка `recovered` не даст: причина лечения уходит с ней, а с правкой периода — остаётся.
// Мутации: не снимать; снимать при любой правке проверки → красный.
#[tokio::test(start_paused = true)]
async fn check_off_clears_repair_reason() {
    let (x, _p) = probed(Be::K, 1, NO_LINK).await;
    x.rec.rule("route replace", Run::Fail);
    x.pass(95).await;
    x.edit(check_edit(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() })).await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    x.edit(check_edit(CheckEdit { enabled: Some(false), ..CheckEdit::default() })).await;
    assert_eq!((x.reason(), x.check().state), (None, CheckState::Off));
}

// Правка одной проверки во время лечения: провал отброшен, `failed` не ушёл — не будет и `recovered`, который
// снял бы причину. Мутация: причина остаётся → красный.
#[tokio::test(start_paused = true)]
async fn dropped_repair_leaves_no_reason() {
    let (x, _p, _dns) = moved(Be::N).await;
    x.f.rule("192.0.2.77", Reply::Delay(secs(10), Box::new(Reply::Status("busy"))));
    tokio::time::sleep(secs(95)).await;
    assert_eq!(x.posts().len(), 1, "{:?}", x.posts());
    crate::log::take_lines();
    x.edit(check_edit(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() })).await;
    assert_eq!(logged("W ", "адрес сервера не применён").len(), 1);
    assert_eq!((x.reason(), x.check().fails), (None, 0));
}

// Команды лечения kernel хуков не дают: своё окно подавило бы повтор причин, а его конец — лишние
// `tunnel.changed`. Мутации: окно после смены порта; после перенацеливания → красный.
#[tokio::test(start_paused = true)]
async fn kernel_repair_opens_no_window() {
    let (mut x, p) = probed(Be::K, 1, NO_LINK).await;
    x.pass(95).await;
    assert_eq!((p.count(), x.renewed()), (3, 1));
    x.changes();
    // До следующей серии: провалы в `down` — рядовые.
    tokio::time::sleep(secs(100)).await;
    assert_eq!((p.count(), x.renewed(), x.changes()), (5, 1, 0));
}

// B17: отказ шага событие не отменяет. Мутация: `return` на отказе → события нет, красный.
#[tokio::test(start_paused = true)]
async fn repair_refusal_still_announces() {
    for refused in ["endpoint", RENEW] {
        let (mut x, _p) = probed(Be::K, 1, NO_LINK).await;
        x.rec.rule(refused, Run::Fail);
        crate::log::take_lines();
        x.pass(100).await;
        assert_eq!(x.check_events(), [CheckEvent::Failed], "{refused}");
        assert_eq!(logged("W ", "проверка:").len(), 1, "{refused}");
        assert_eq!(x.renewed(), 1, "{refused}");
        assert_eq!(x.log().last().unwrap().transition, Some(Transition::Failed), "{refused}");
    }
}
