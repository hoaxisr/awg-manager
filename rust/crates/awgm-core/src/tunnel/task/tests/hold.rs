//! Исключение из политик доступа, пока нет связи (pingcheck B11 п. 1, B12, B15): порог, возврат, отказы.

use super::*;
use super::check::{NO_LINK, check_edit, probed_with, secs};
use crate::tunnel::probe::FakeProbe;
use awgm_proto::check::{CheckEdit, CheckState};

pub(super) const LTE: &str = "UsbLte0";
pub(super) const WAN: &str = "PPPoE0";
pub(super) const P0: &str = "Policy0";
const P1: &str = "Policy1";
/// Команда снятия (nativewg) и команда возврата.
pub(super) const DENY: &str = r#""global":true,"interface":"Wireguard2","no":true"#;
pub(super) const PERMIT: &str = "\"order\"";

pub(super) fn hold_on() -> CheckEdit {
    CheckEdit { hold: Some(true), ..CheckEdit::default() }
}

impl Fx {
    /// Политика роутера и разрешённые в ней, по порядку.
    pub(super) fn policy(&self, name: &str, description: &str, permits: &[&str]) {
        permits.iter().for_each(|id| self.global(id, true));
        let list: Vec<Value> = permits.iter().map(|i| json!({"enabled": true, "interface": i})).collect();
        self.f.policies(|m| m.insert(name.into(), json!({"description": description, "permit": list})));
    }

    /// `ip global` интерфейса: без него роутер команду политики отвергает.
    fn global(&self, id: &str, on: bool) {
        self.f.set_iface(id, json!({"global": on}));
    }

    pub(super) fn permits(&self, name: &str) -> Vec<String> {
        let list = self.f.policies(|m| m[name]["permit"].as_array().cloned()).unwrap();
        list.iter().filter(|e| e["no"] != true).map(|e| e["interface"].as_str().unwrap().to_owned()).collect()
    }

    /// Посланные команды политик с этой подстрокой.
    pub(super) fn policy_posts(&self, pat: &str) -> usize {
        self.posts().iter().filter(|v| v.pointer("/ip/policy").is_some() && v.to_string().contains(pat)).count()
    }

    pub(super) fn policy_reads(&self) -> usize {
        self.f.gets("/rci/show/rc/ip/policy")
    }

    /// Удержания записи: политика и место.
    pub(super) fn holds(&self) -> Vec<(String, u32)> {
        self.t().holds().iter().map(|h| (h.policy.clone(), h.order)).collect()
    }

    /// Удержан в «Гостях» на своём месте.
    pub(super) fn assert_held(&self, case: &str) {
        assert_eq!((self.permits(P0), self.holds()), (vec![LTE.to_owned(), WAN.to_owned()], vec![(P0.to_owned(), 1)]), "{case}");
    }

    /// В «Гостях» все на местах, удержаний нет.
    pub(super) fn assert_back(&self, case: &str) {
        assert_eq!((self.permits(P0), self.holds()), (vec![LTE.to_owned(), self.be.ndms().to_owned(), WAN.to_owned()], vec![]), "{case}");
    }
}

/// Принятый туннель с `hold`, второй из трёх в политике «Гости»; первая проба — в полёте.
pub(super) async fn holding(be: Be, cause: Option<CheckCause>) -> (Fx, Arc<FakeProbe>) {
    let (x, p) = probed_with(be, 1, cause, |c| c.check = Some(hold_on())).await;
    x.policy(P0, "Гости", &[LTE, be.ndms(), WAN]);
    (x, p)
}

/// То же за порогом: разрешение снято. Следующая проба — через 40 с.
pub(super) async fn held(be: Be) -> (Fx, Arc<FakeProbe>) {
    let (x, p) = holding(be, NO_LINK).await;
    x.pass(95).await;
    x.assert_held("порог");
    (x, p)
}

// B11 п. 1, B12, B19; снятие роутер не сохраняет, возврат — сохраняет, и `recovered` уходит после него. Мутации: возврат
// по одной удаче; после `recovered`; снятие через `write`; возврат без сохранения; снимать только при `no_link` →
// красный.
#[tokio::test(start_paused = true)]
async fn threshold_denies_and_two_successes_return() {
    for (be, cause) in [(Be::K, CheckCause::NoLink), (Be::N, CheckCause::NoLink), (Be::K, CheckCause::NotWarp)] {
        let case = format!("{be:?} {cause:?}");
        let (mut x, p) = holding(be, Some(cause)).await;
        x.pass(50).await;
        assert_eq!((x.policy_posts(""), x.holds()), (0, vec![]), "{case}: до порога");
        // Приём сохраняет своё.
        let was = saves(&x.f).len();
        x.pass(45).await;
        x.assert_held(&case);
        assert_eq!((x.check_events(), x.check().holds), (vec![CheckEvent::Failed], vec!["Гости".to_owned()]), "{case}");
        p.answer(secs(1), None);
        x.pass(45).await;
        x.assert_held(&case);
        assert_eq!(saves(&x.f).len(), was, "{case}");
        x.f.rule(PERMIT, Reply::Delay(secs(10), Box::new(Reply::Ok)));
        tokio::time::sleep(secs(45)).await;
        assert_eq!((x.policy_posts(PERMIT), x.check_events()), (1, vec![]), "{case}: команда в пути");
        x.pass(10).await;
        x.assert_back(&case);
        assert_eq!((x.check_events(), x.check().holds), (vec![CheckEvent::Recovered], vec![]), "{case}");
        x.pass(60).await;
        assert_eq!((saves(&x.f).len(), x.policy_posts("")), (was + 1, 2), "{case}");
    }
}

// Медленный туннель работает: из политик не убирается и не лечится, а модуль о серии узнаёт. Мутации: событие `slow`
// снимает разрешение; медленная серия роняет состояние → красный.
#[tokio::test(start_paused = true)]
async fn slow_tunnel_is_not_held() {
    for be in [Be::K, Be::N] {
        let limit = CheckEdit { max_latency_ms: Some(Some(150)), ..hold_on() };
        let (mut x, p) = probed_with(be, 1, None, |c| c.check = Some(limit)).await;
        x.policy(P0, "Гости", &[LTE, be.ndms(), WAN]);
        p.latency(240);
        let sent = x.lines().len();
        x.pass(300).await;
        assert!(p.count() > 6, "{be:?}: {}", p.count());
        assert_eq!(x.check_events(), [CheckEvent::Slow, CheckEvent::Slow], "{be:?}");
        x.assert_back("медленный");
        assert_eq!((x.policy_posts(""), x.lines().len(), x.reason()), (0, sent, None), "{be:?}");
        assert_eq!((x.check().state, x.check().fails, x.check().slow), (CheckState::Ok, 0, true), "{be:?}");
        p.latency(62);
        x.pass(50).await;
        assert!(!x.check().slow && x.check_events().is_empty(), "{be:?}");
    }
}

// Q5: ядро, упавшее после снятия, должно знать, что вернуть, а панель — откуда убран: политика без описания названа
// именем. Мутации: запись после команды; отказ записи не мешает снять; в запись — описание как есть → красный.
#[tokio::test(start_paused = true)]
async fn hold_is_recorded_before_deny() {
    let (x, _p) = holding(Be::N, NO_LINK).await;
    x.policy(P1, "", &["Wireguard2"]);
    x.f.rule(DENY, Reply::Delay(secs(10), Box::new(Reply::Ok)));
    tokio::time::sleep(secs(95)).await;
    assert_eq!((x.policy_posts(DENY), x.holds()), (1, vec![(P0.to_owned(), 1), (P1.to_owned(), 0)]));
    assert_eq!(x.t().holds().iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["Гости", P1]);

    let (x, _p) = holding(Be::N, NO_LINK).await;
    std::fs::create_dir(x._d.join("core.json.part")).unwrap();
    crate::log::take_lines();
    x.pass(95).await;
    x.assert_back("не записано");
    assert_eq!((x.policy_posts(""), logged("W ", "не записано").len()), (0, 1));
}

// Чужие политики ведут другие программы; своё удержание возвращается в любую. Мутации: снимать все; возвращать только в
// стандартные → красный.
#[tokio::test(start_paused = true)]
async fn foreign_policy_not_denied_but_returned() {
    let (x, p) = holding(Be::N, NO_LINK).await;
    x.policy("HydraRoute", "", &["Wireguard2"]);
    x.pass(95).await;
    x.assert_held("порог");
    assert_eq!(x.permits("HydraRoute"), ["Wireguard2"]);
    x.policy("HydraRoute", "", &[WAN]);
    x.owned(|d, id| {
        let mut h = d.tunnels.get(id).unwrap().holds().to_vec();
        h.push(record::PolicyHold { policy: "HydraRoute".into(), name: "HydraRoute".into(), order: 0 });
        record::set_holds(d, id, h)
    })
    .await;
    p.answer(secs(1), None);
    x.pass(90).await;
    x.assert_back("связь есть");
    assert_eq!(x.permits("HydraRoute"), ["Wireguard2", WAN]);
}

// Решает живой список. Мутация: удержанную по записи политику пропускать → красный.
#[tokio::test(start_paused = true)]
async fn hand_returned_permit_denied_by_next_series() {
    let (x, _p) = held(Be::N).await;
    x.policy(P0, "Гости", &["Wireguard2", LTE, WAN]);
    x.pass(90).await;
    assert_eq!(x.policy_posts(DENY), 1, "серия не кончилась");
    x.pass(45).await;
    // Место — то, куда поставил человек.
    assert_eq!((x.permits(P0), x.holds()), (vec![LTE.to_owned(), WAN.to_owned()], vec![(P0.to_owned(), 0)]));
}

// B15. Политик две, в одной отказ: она повторяется сериями, вторую не трогают, и флеш серии не пишут. Связь вернулась —
// не снятое стирается без команды. Мутации: отказ прерывает остальные; строка стёрта при отказе; повтор переставляет
// строки (`core.json` переписан) → красный.
#[tokio::test(start_paused = true)]
async fn refused_deny_repeats_every_series() {
    use std::os::unix::fs::MetadataExt;
    let (x, p) = holding(Be::N, NO_LINK).await;
    x.policy(P1, "", &["Wireguard2"]);
    x.f.rule("\"Policy0\"", Reply::Status("busy"));
    crate::log::take_lines();
    x.pass(95).await;
    let both = vec![(P0.to_owned(), 1), (P1.to_owned(), 0)];
    assert_eq!((x.permits(P0).len(), x.permits(P1).len(), x.holds()), (3, 0, both.clone()));
    assert_eq!((logged("W ", "не исключён").len(), x.check().holds), (1, vec!["Гости".to_owned(), P1.to_owned()]));
    let ino = || std::fs::metadata(x._d.join("core.json")).unwrap().ino();
    let was = ino();
    x.pass(45 * 6).await;
    assert_eq!((x.policy_posts(P0), x.policy_posts(P1), x.holds(), ino() == was), (3, 1, both, true));
    p.answer(secs(1), None);
    x.pass(90).await;
    x.assert_back("связь есть");
    assert_eq!((x.permits(P1), x.policy_posts(P0)), (vec!["Wireguard2".to_owned()], 3));
}

// B12, B15. У интерфейса сняли `ip global`: роутер возврат отвергает, флеш его не пишется. Мутации: строку стереть до
// ответа; сохранение при отказе; повтор только с `recovered` → красный.
#[tokio::test(start_paused = true)]
async fn refused_return_repeats_on_success() {
    let (x, p) = held(Be::N).await;
    x.global("Wireguard2", false);
    let was = saves(&x.f).len();
    p.answer(secs(1), None);
    crate::log::take_lines();
    x.pass(90 + 45).await;
    x.assert_held("отказ");
    assert_eq!((x.policy_posts(PERMIT), logged("W ", "не возвращён").len(), x.check().state), (2, 2, CheckState::Ok));
    x.pass(60).await;
    assert_eq!(saves(&x.f).len(), was);
    x.global("Wireguard2", true);
    x.pass(45).await;
    x.assert_back("принято");
    x.pass(60).await;
    assert_eq!(saves(&x.f).len(), was + 1);
}

// Команда по несуществующей политике её создала бы. Мутация: слать всегда → красный.
#[tokio::test(start_paused = true)]
async fn nothing_to_return_drops_hold_silently() {
    for removed in [true, false] {
        let (x, p) = held(Be::N).await;
        if removed {
            x.f.policies(|m| m.clear());
        } else {
            x.policy(P0, "Гости", &["Wireguard2"]);
        }
        p.answer(secs(1), None);
        x.pass(90).await;
        assert_eq!((x.holds(), x.policy_posts(PERMIT)), (vec![], 0), "{removed}");
        assert_eq!(x.f.policies(|m| m.len()), usize::from(!removed), "{removed}");
    }
}

// B4. Мутация: снимать до проверки пути → красный.
#[tokio::test(start_paused = true)]
async fn dead_wan_denies_nothing() {
    let (x, _p) = holding(Be::N, NO_LINK).await;
    x.no_wan();
    x.pass(300).await;
    assert_eq!((x.check().state, x.policy_reads(), x.holds()), (CheckState::Paused, 0, vec![]));
}

// Мутация: читать политики всегда → красный.
#[tokio::test(start_paused = true)]
async fn hold_off_never_reads_policies() {
    let (x, p) = holding(Be::N, NO_LINK).await;
    x.edit(check_edit(CheckEdit { hold: Some(false), ..CheckEdit::default() })).await;
    x.pass(300).await;
    assert_eq!(x.check().state, CheckState::Down);
    p.answer(secs(1), None);
    x.pass(135).await;
    assert_eq!((x.check().state, x.policy_reads(), x.policy_posts("")), (CheckState::Ok, 0, 0));
}

// Без удержаний и удачи политик не читают. Мутация: читать до проверки `holds` → красный.
#[tokio::test(start_paused = true)]
async fn routine_success_never_reads_policies() {
    let (x, _p) = holding(Be::N, None).await;
    x.pass(300).await;
    assert_eq!((x.check().state, x.policy_reads()), (CheckState::Ok, 0));
}
