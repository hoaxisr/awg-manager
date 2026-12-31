//! Проверка связи туннелей модулей (pingcheck, пункт «Туннели модулей»). Чтение списка — на идущих часах, пробы — на
//! остановленных.

use awgm_proto::check::{CheckCause, CheckEdit};

use super::*;
use crate::tunnel::checks::{LogEntry, Transition};

const DE: &str = "x-foo:de-1";
const NO_LINK: Option<CheckCause> = Some(CheckCause::NoLink);

fn id() -> GuestTunnelId {
    DE.parse().unwrap()
}

/// `de-1` в состоянии `state` на своём интерфейсе.
fn de(state: &str) -> Value {
    let mut t = one("de-1", "Германия", state, json!("OpkgTun7"));
    if state == "error" {
        t["note"] = json!("нет ответа");
    }
    json!([t])
}

/// `de-1` работает, пробы длятся секунду; часы остановлены.
async fn checked(cause: Option<CheckCause>) -> Gx {
    let mut x = gx().await;
    x.probe.answer(Duration::from_secs(1), cause);
    x.iface("OpkgTun7", "Дом [awgm:x-foo/de-1]", 0);
    x.lists(de("running"));
    x.start();
    x.ready().await;
    x.changed("listed").await;
    tokio::time::pause();
    x
}

impl Gx {
    /// Прошло `n` секунд, всё накопившееся разобрано.
    async fn pass(&self, n: u64) {
        tokio::time::sleep(Duration::from_secs(n)).await;
    }

    /// Модуль сообщил о новом списке.
    async fn relist(&mut self, tunnels: Value) {
        tokio::time::resume();
        self.lists(tunnels);
        self.publish("x-foo.tunnels");
        self.changed("listed").await;
        tokio::time::pause();
        self.pass(1).await;
    }

    fn state(&self) -> Value {
        serde_json::to_value(self.g.check(&id()).unwrap().state).unwrap()
    }

    fn log(&self) -> Vec<LogEntry> {
        self.w.checks.log(Some(&id().into()), 0, usize::MAX).0
    }

    fn turns(&self) -> Vec<Transition> {
        self.log().iter().filter_map(|e| e.transition).collect()
    }

    /// События проверки с прошлого раза: кому (`*` — всем) и что.
    fn told(&mut self) -> Vec<(String, Value)> {
        let of = |e: &Event| match e {
            Event::Core(e @ CoreEvent::TunnelCheck { .. }) => Some(("*".to_owned(), e.data())),
            Event::Module { to, event } => Some((to.to_string(), event.data())),
            _ => None,
        };
        std::iter::from_fn(|| self.tap.try_recv().ok()).filter_map(|e| of(&e)).collect()
    }
}

// B5, B7. Мутации: проба без устройства; период не из настроек; первая — через период → красный.
#[tokio::test]
async fn guest_probed_through_its_device_by_its_settings() {
    let x = checked(None).await;
    let edit = CheckEdit { interval_sec: Some(60), target: Some("http://192.0.2.1/".into()), ..CheckEdit::default() };
    x.g.edit_check(&id(), edit).await.unwrap();
    x.pass(100).await;
    // Первая могла уйти раньше, чем правка ответила; прежнюю отличает адрес.
    let runs: Vec<_> = x.probe.runs().into_iter().filter(|(_, s)| s.target == "http://192.0.2.1/").collect();
    let at: Vec<u64> = runs.iter().map(|(t, _)| (*t - runs[0].0).as_secs()).collect();
    assert_eq!(at, [0, 60]);
    let s = &runs[0].1;
    assert_eq!((s.iface.as_str(), &s.dns[..]), ("opkgtun7", &[][..]));
    assert_eq!(x.state(), "ok");
}

// B17. Мутации: событие всем; `recovered` с одного успеха; лечить или убирать из политик → красный.
#[tokio::test]
async fn guest_threshold_is_told_to_its_owner_only() {
    let mut x = checked(NO_LINK).await;
    x.f.clear();
    x.pass(6 * 45).await;
    let at = |e: &LogEntry| ("x-foo".to_owned(), json!({"id": DE, "state": "failed", "cause": "no_link", "at": e.at}));
    let log = x.log();
    assert_eq!((log.len(), x.told()), (6, vec![at(&log[2]), at(&log[5])]));
    assert_eq!(x.state(), "down");
    assert!(x.f.posts().is_empty(), "{:?}", x.f.posts());
    x.probe.answer(Duration::from_secs(1), None);
    x.pass(45).await;
    assert_eq!(x.told(), []);
    x.pass(45).await;
    let back = json!({"id": DE, "state": "recovered", "at": x.log().last().unwrap().at});
    assert_eq!((x.told(), x.state()), (vec![("x-foo".to_owned(), back)], json!("ok")));
}

// Модуль сменил сервер — проверка началась заново, а две удачи обещаны и тогда (MODULES.md §2). Мутация:
// `recovered` с первой → красный.
#[tokio::test]
async fn guest_recovers_by_two_successes_after_restart_of_check() {
    let mut x = checked(NO_LINK).await;
    x.pass(3 * 45).await;
    assert_eq!(x.told().len(), 1);
    x.relist(de("reconnecting")).await;
    x.probe.answer(Duration::from_secs(1), None);
    x.relist(de("running")).await;
    x.pass(3).await;
    assert_eq!((x.state(), x.told()), (json!("ok"), vec![]));
    x.pass(45).await;
    assert_eq!(x.told().iter().map(|(_, e)| e["state"].clone()).collect::<Vec<_>>(), ["recovered"]);
}

// B3, B4. Мутации: проверять при любом состоянии; без интерфейса; у стоящего модуля; пауза — на каждый список → красный.
#[tokio::test]
async fn guest_not_running_is_paused_once() {
    let mut x = checked(None).await;
    x.pass(3).await;
    let no_iface = json!([one("de-1", "Германия", "running", Value::Null)]);
    x.relist(de("connecting")).await;
    let n = x.probe.count();
    for list in [de("reconnecting"), de("error"), de("stopped"), no_iface] {
        x.relist(list.clone()).await;
        x.pass(100).await;
        assert_eq!((x.probe.count(), x.state()), (n, json!("paused")), "{list}");
    }
    assert_eq!(x.turns(), [Transition::Paused]);
    x.relist(de("running")).await;
    x.pass(3).await;
    assert_eq!((x.probe.count(), x.turns()), (n + 1, vec![Transition::Paused, Transition::Resumed]));

    tokio::time::resume();
    x.m.stop(FOO).await.unwrap();
    tokio::time::pause();
    x.pass(100).await;
    assert_eq!((x.probe.count(), x.state()), (n + 1, json!("paused")));
    assert_eq!(x.told(), []);
}

// Мутация: хук об интерфейсе не будит проверку → красный.
#[tokio::test]
async fn guest_probed_once_its_device_appears() {
    let mut x = checked(None).await;
    let dev = x.w.sysfs.join("opkgtun7");
    std::fs::rename(&dev, x.d.join("away")).unwrap();
    x.relist(de("running")).await;
    let n = x.probe.count();
    x.pass(100).await;
    assert_eq!((x.probe.count(), x.state()), (n, json!("paused")));
    std::fs::rename(x.d.join("away"), &dev).unwrap();
    x.w.bus.publish(Event::Core(CoreEvent::IfaceChanged { id: "OpkgTun7".into(), hook: HookName::IfLayerChanged }));
    x.pass(3).await;
    assert_eq!((x.probe.count(), x.state()), (n + 1, json!("ok")));
}

// Мутации: проверять выключенную; включённую — только со следующей перемены → красный.
#[tokio::test]
async fn guest_check_switched_off_and_on() {
    let mut x = checked(None).await;
    x.pass(3).await;
    let edit = |on| CheckEdit { enabled: Some(on), ..CheckEdit::default() };
    x.g.edit_check(&id(), edit(false)).await.unwrap();
    x.changed("check").await;
    let n = x.probe.count();
    x.pass(100).await;
    assert_eq!((x.probe.count(), x.state()), (n, json!("off")));
    x.g.edit_check(&id(), edit(true)).await.unwrap();
    // Счёт — заново: до итога первой пробы ответа нет.
    x.pass(0).await;
    assert_eq!((x.probe.count(), x.state()), (n + 1, json!("waiting")));
}

// П4. Мутация: провал засчитан и без интернета → красный.
#[tokio::test]
async fn guest_not_blamed_without_internet() {
    let mut x = checked(NO_LINK).await;
    x.wans.send_replace(Wans::default());
    x.pass(6 * 45).await;
    assert_eq!((x.state(), x.told(), x.turns()), (json!("paused"), vec![], vec![Transition::Paused]));
    x.wans.send_replace(Wans { now: Some("ISP".into()), ..Wans::default() });
    x.pass(3 * 45).await;
    assert_eq!((x.state(), x.told().len()), (json!("down"), 1));
}

// B20. Мутации: внеочередная ждёт срока; идущая начата второй раз; о стоящем — без записи; чужой id принят → красный.
#[tokio::test]
async fn guest_checked_on_request() {
    let mut x = checked(None).await;
    x.pass(3).await;
    let n = x.probe.count();
    x.g.check_now(Some(&id())).unwrap();
    x.pass(0).await;
    x.g.check_now(None).unwrap();
    x.pass(3).await;
    assert_eq!((x.probe.count(), x.log().len()), (n + 1, n + 1));
    x.relist(de("stopped")).await;
    x.g.check_now(Some(&id())).unwrap();
    x.pass(3).await;
    assert_eq!((x.probe.count(), x.log().last().unwrap().error.as_str()), (n + 1, "пропущено: проверка сейчас не идёт"));
    assert!(x.g.check_now(Some(&"x-foo:nl".parse().unwrap())).is_err());
}

// Мутации: проба удалённого не брошена; журнал остался → красный.
#[tokio::test]
async fn guest_removed_takes_its_check_along() {
    let mut x = checked(None).await;
    x.pass(3).await;
    x.probe.hang();
    x.pass(45).await;
    assert_eq!((x.probe.live(), x.log().len()), (1, 1));
    x.relist(json!([])).await;
    assert_eq!((x.probe.live(), x.log().len()), (0, 0));
    assert!(x.g.check(&id()).is_none());
}
