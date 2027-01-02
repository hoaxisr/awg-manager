//! Перевод с модуля ядра на средства Keenetic (B52): порядок команд, отказ на каждом шаге, остатки.

use super::check::secs;
use super::hold::{LTE, P0, WAN};
use super::swap::whole;
use super::*;

pub(super) const OLD: &str = "OpkgTun3";
pub(super) const NEW: &str = "Wireguard2";
/// Политика, заведённая не веб-интерфейсом.
const OWN: &str = "Guests";

/// Туннель kernel, которому роутер отдаст `Wireguard2`; стоит в двух политиках. Задача запущена, событий не было.
pub(super) async fn kernel_tunnel(conf: &str, dev: Option<&str>, edit: impl FnOnce(&mut TunnelCreate)) -> Fx {
    let mut x = fx(Be::K, conf, dev, edit).await;
    x.router();
    x.policy(P0, "Гости", &[LTE, OLD, WAN]);
    x.policy("Policy1", "", &[OLD, WAN]);
    x.policy(OWN, "", &[WAN, OLD]);
    x.policy("Policy2", "", &[WAN]);
    x.go();
    x
}

impl Fx {
    pub(super) fn router(&self) {
        self.f.rule("\"import\"", Reply::Imported { created: NEW, intersects: "" });
        self.f.rule("\"name\":\"Wireguard2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg2"}}}"#));
        std::fs::create_dir_all(self.w.sysfs.join("nwg2")).unwrap();
    }

    fn ask(&self) -> oneshot::Receiver<Result<(), TunnelError>> {
        let (tx, rx) = oneshot::channel();
        self.ev(Event::Convert(tx));
        rx
    }

    pub(super) async fn convert(&self) -> Result<(), TunnelError> {
        let r = self.ask().await.unwrap();
        self.sync().await;
        r
    }

    /// Команды роутеру коротко, по порядку.
    fn steps(&self) -> Vec<String> {
        let one = |p: &Value| {
            if p.is_array() {
                return if p.to_string().contains(r#""up":true"#) { "start" } else if p.to_string().contains("security-level") { "settings" } else { "batch" }.to_owned();
            }
            if p.to_string().contains("\"import\"") {
                return "import".to_owned();
            }
            if let Some(o) = p.pointer("/ip/policy").and_then(Value::as_object) {
                let (name, v) = o.iter().next().unwrap();
                return format!("permit {name} {} {}", v["permit"]["interface"].as_str().unwrap(), v["permit"]["order"]);
            }
            p.to_string()
        };
        self.posts().iter().map(one).collect()
    }

    pub(super) fn listed(&self, id: &str) -> bool {
        self.f.iface(id).is_some()
    }

    fn all_permits(&self) -> Vec<Vec<String>> {
        [P0, "Policy1", OWN, "Policy2"].iter().map(|p| self.permits(p)).collect()
    }
}

pub(super) fn down() -> String {
    up_b(OLD, false).to_string()
}

fn gone(id: &str) -> String {
    remove_b(id).to_string()
}

/// Порядок удачного перевода работающего — до старта нового.
fn order() -> Vec<String> {
    let permits = [("Guests", 1), ("Policy0", 1), ("Policy1", 0)].map(|(p, n)| format!("permit {p} {NEW} {n}"));
    ["import".to_owned(), "settings".to_owned()].into_iter().chain(permits).chain([down(), gone(OLD)]).collect()
}

// Поднятый kernel, третий, второй и первый в политиках, с маршрутом по умолчанию и диапазоном keepalive. Мутации: новый
// поднят до `down` прежнего; прежний гасится раньше разрешений; снятие `ip global` перед `no interface`; только
// стандартные политики; место — в конец; id или ключ новые; `default_route` прежний; `ifdestroyed` не дождались, а
// карта прежняя (адрес занят) → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_running_kernel_becomes_native_in_order() {
    let mut x = kernel_tunnel("running", Some("amneziawg"), |c| {
        (c.default_route, c.peer.persistent_keepalive) = (true, Some("25-35".into()));
    })
    .await;
    x.f.set_iface(OLD, json!({"address": "10.0.0.2"}));
    x.w.ndms.ifaces().mark_dirty();
    x.on(Event::Boot).await;
    x.f.clear();
    let was = x.t();
    assert_eq!(x.convert().await, Ok(()));
    let steps = x.steps();
    assert_eq!(steps[..7], order(), "{steps:#?}");
    assert_eq!(steps.iter().filter(|s| *s == "start").count(), 1, "{steps:#?}");
    assert!(steps[7..].iter().all(|s| s == "start" || s == "batch"), "{steps:#?}");
    let t = x.t();
    assert_eq!((t.backend(), t.link().unwrap().ndms(), t.link().unwrap().kernel(), t.default_route()), (Backend::NativeWg, NEW, "nwg2", false));
    assert_eq!((t.name(), t.enabled(), t.intent_rev()), (was.name(), was.enabled(), was.intent_rev()));
    assert!(t.interface() == was.interface() && t.peer() == was.peer() && t.check() == was.check());
    assert!(!t.stale() && !t.restart_pending());
    // Маршрут прежнего снят, новый ведёт свой, раньше своего `up` (B54).
    let lines = x.lines();
    let at = |s: &str| lines.iter().rposition(|l| l.contains(s)).unwrap_or_else(|| panic!("нет {s}: {lines:?}"));
    assert!(at("route del 192.0.2.1/32 dev ppp0") < at("route replace 192.0.2.1/32"), "{lines:?}");
    assert_eq!(t.endpoint_route().unwrap().dev, "ppp0");
    let at = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(x.all_permits(), [at(&[LTE, NEW, WAN]), at(&[NEW, WAN]), at(&[WAN, NEW]), at(&[WAN])]);
    assert_eq!((x.listed(OLD), x.reason()), (false, None));
    assert_eq!(x.f.iface(NEW).unwrap()["description"], LABEL);
    assert!(x.lines().iter().any(|l| l.ends_with("link del dev opkgtun3")), "{:?}", x.lines());
    assert_eq!(logged("W", "занят опущенным"), [""; 0]);
    // Детям — и падение, и подъём: путь у них в устройство, которого больше нет.
    let mut said = Vec::new();
    while let Ok(n) = x.notices.as_mut().unwrap().try_recv() {
        match n {
            Notice::Fell(_) => said.push("fell"),
            Notice::Up(_) => said.push("up"),
            _ => {}
        }
    }
    assert_eq!(said.iter().rev().take(2).collect::<Vec<_>>(), [&"up", &"fell"]);
}

// Отказ на каждом шаге до записи: роутер, политики и `core.json` — как были, туннель работает; после записи — новый
// работает, а остаток снимает старт ядра. Мутации: новый не снесён; прежний гасится раньше разрешений;
// отказ сноса — отказ перевода; остаток не снят → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_refusal_leaves_old_working() {
    let down = down();
    for at in ["\"import\"", "security-level", "\"order\":0", &*down] {
        let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
        x.on(Event::Boot).await;
        let (was, permits) = (x.t(), x.all_permits());
        // Правила фейка — первое совпавшее: отказ — раньше ответа импорта.
        x.f.clear_rules();
        x.f.rule(at, Reply::Status("nope"));
        x.router();
        let ran = x.lines().len();
        assert!(matches!(x.convert().await, Err(TunnelError::Failed(Reason::Rejected(_)))), "{at}");
        assert_eq!((x.listed(NEW), x.listed(OLD), x.all_permits()), (false, true, permits), "{at}");
        assert!(x.t() == was, "{at}");
        assert_eq!((x.reason(), x.f.iface(OLD).unwrap()["conf-layer"].as_str().map(str::to_owned)), (None, Some("running".into())), "{at}");
        assert_eq!(x.lines()[ran..], [""; 0], "{at}");
    }
    let mut x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
    x.on(Event::Boot).await;
    x.f.rule(&gone(OLD), Reply::Status("nope"));
    assert_eq!(x.convert().await, Ok(()));
    assert_eq!((x.t().link().unwrap().ndms(), x.listed(OLD), x.reason()), (NEW, true, None));
    assert_eq!(logged("W", "прежний интерфейс OpkgTun3 не снесён").len(), 1);
    x.f.clear_rules();
    x.router();
    x.h = None;
    x.go();
    x.on(Event::Boot).await;
    assert_eq!((x.listed(OLD), x.listed(NEW)), (false, true));
}

// Пока шёл импорт, туннель увели к родителю на модуле ядра: записать перевод нельзя, прежний поднят снова. Мутация:
// записано то, что проверили до импорта / прежний не поднят → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_record_changed_to_unfit_raises_old_back() {
    let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
    x.on(Event::Boot).await;
    x.f.clear_rules();
    x.f.rule("\"import\"", Reply::Delay(secs(2), Box::new(Reply::Imported { created: NEW, intersects: "" })));
    x.router();
    let asked = x.ask();
    x.f.wait_reqs(|r| r.iter().any(|q| q.body.to_string().contains("\"import\""))).await;
    let parent: TunnelId = PARENT.parse().unwrap();
    x.owned(move |d, id| {
        record::create(d, parent.clone(), sample("par"), None, 1)?;
        record::edit(d, id, record::TunnelEdit { wan: Some(WanRef::Tunnel(parent)), ..Default::default() }, None)
    })
    .await;
    let r = asked.await.unwrap();
    assert!(matches!(&r, Err(TunnelError::Record(RecordError::NoConvert(m))) if m.contains("«par»")), "{r:?}");
    x.sync().await;
    assert_eq!((x.t().backend(), x.listed(NEW), x.listed(OLD)), (Backend::Kernel, false, true));
    assert_eq!(x.ups().last(), Some(&true), "{:?}", x.ups());
}

// Устройства нет: модуль не загружен либо роутер обновили, и его не поставили. `down` роутер такому отверг бы, а
// перевод — как раз выход. Мутация: прежний гасится как обычно → отказ, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_without_device_old_is_only_removed() {
    let x = kernel_tunnel("running", None, |_| {}).await;
    x.f.rule(&down(), Reply::Status("system failed"));
    x.f.rule("no ip global", Reply::Status("system failed"));
    assert_eq!(x.convert().await, Ok(()));
    let want: Vec<String> = order().into_iter().filter(|s| *s != down()).collect();
    assert_eq!(x.steps()[..6], want, "{:#?}", x.steps());
    assert_eq!((x.listed(OLD), x.reason()), (false, None));
}

// На роутере прежнего нет — ещё не запускали или снесли: заводится новый, выключенный так и остаётся. Мутация: выход без
// `link`; выключенный поднят → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_disabled_without_record_gets_one_and_stays_down() {
    for linked in [true, false] {
        let x = kernel_tunnel("disabled", None, |_| {}).await;
        x.f.drop_iface(OLD);
        x.intent(false).await;
        if !linked {
            x.owned(|d, id| record::set_link(d, id, None)).await;
        }
        assert_eq!(x.convert().await, Ok(()), "{linked}");
        assert_eq!(x.steps(), ["import", "settings"], "{linked}");
        assert_eq!((x.t().link().unwrap().ndms(), x.t().enabled(), x.ups()), (NEW, false, vec![false]), "{linked}");
    }
}

// Запись роутера уже не наша — ни одной команды. Мутация: без доказательства → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_foreign_record_refused_without_commands() {
    let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
    x.iface(OLD, "дом [awgm:t-zzzzzz]", "running");
    assert_eq!(x.convert().await, Err(TunnelError::Failed(Reason::Foreign(OLD.into()))));
    assert_eq!((x.posts(), x.lines()), (vec![], Vec::<String>::new()));
    assert_eq!(x.t().backend(), Backend::Kernel);
}

// Описание стёрли, а устройство — наше: метка ставится до перевода, иначе прерванный не доберёт старт ядра. Мутация:
// без метки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_old_is_labelled_first() {
    let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
    x.f.set_iface(OLD, json!({"description": ""}));
    assert_eq!(x.convert().await, Ok(()));
    assert!(x.posts()[0]["interface"][OLD]["description"] == LABEL, "{:?}", x.posts()[0]);
}

// Убранный из политики, пока не было связи, возвращается на своё место уже новым интерфейсом. Мутация: удержания
// стёрты вместе с `link` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_held_returns_as_new() {
    let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
    x.policy(P0, "Гости", &[LTE, WAN]);
    let hold = record::PolicyHold { policy: P0.into(), name: "Гости".into(), order: 1 };
    x.owned(move |d, id| record::set_holds(d, id, vec![hold])).await;
    assert_eq!(x.convert().await, Ok(()));
    assert_eq!((x.permits(P0), x.holds()), (vec![LTE.to_owned(), NEW.to_owned(), WAN.to_owned()], vec![]));
}

// Второе нажатие и «Удалить», пришедшие по ходу, разбираются над новым. Мутация: задача после перевода не та же, и
// очередь брошена → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_queue_survives() {
    let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
    let (first, second, del) = (x.ask(), x.ask(), x.delete());
    assert_eq!(del.await, Ok(()));
    assert_eq!(first.await.unwrap(), Ok(()));
    let again = RecordError::NoConvert("туннель уже работает средствами Keenetic".into());
    assert_eq!(second.await.unwrap(), Err(TunnelError::Record(again)));
    assert_eq!((x.listed(OLD), x.listed(NEW)), (false, false));
}

// Сервер и ключ сменили, пока шёл импорт: новая запись догоняет правку. Сменили до него, а `Edited` стоит в очереди:
// импортирована уже новая, и прежнего пира снимать не у чего. Мутации: `applied` — не импортированное; `working` не
// записан → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_edit_during_import_is_applied() {
    for before in [false, true] {
        let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
        x.f.clear_rules();
        x.f.rule("\"import\"", Reply::Delay(secs(2), Box::new(Reply::Imported { created: NEW, intersects: "" })));
        x.router();
        let (old, e) = (x.t(), whole(&x.t()));
        let edit = x.owned(move |d, id| record::edit(d, id, e, None));
        let importing = || x.f.wait_reqs(|r| r.iter().any(|q| q.body.to_string().contains("\"import\"")));
        let asked = if before {
            edit.await;
            let asked = x.ask();
            importing().await;
            asked
        } else {
            let asked = x.ask();
            importing().await;
            edit.await;
            asked
        };
        let key = x.t().peer().public_key.clone();
        assert_ne!(key, KEY);
        x.f.set_peer(NEW, if before { &key } else { KEY }, "192.0.2.1");
        x.ev(Event::Edited(Box::new(old)));
        assert_eq!(asked.await.unwrap(), Ok(()));
        x.sync().await;
        let t = x.t();
        assert_eq!((x.reason(), t.restart_pending(), t.stale()), (None, false, false), "{before}");
        let keys: Vec<String> = x.f.peers(NEW).into_iter().map(|p| p.0).collect();
        assert_eq!(keys, [key], "{before}");
        let removed = x.posts().iter().any(|p| p.to_string().contains(KEY) && p.to_string().contains(r#""no":true"#));
        assert_eq!(removed, !before, "{:#?}", x.posts());
    }
}

// Остатки прерванного перевода, по обе стороны записи, снимает старт ядра и сам перевод; чужое, создаваемое и туннель
// без `link` — нет. Мутации: остаток — и свой интерфейс; без проверки `creating`; сносится и без метки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_leftovers_swept_on_boot() {
    for (be, left) in [(Be::K, "Wireguard5"), (Be::N, "OpkgTun9")] {
        for (case, swept) in [("linked", true), ("creating", false), ("unlinked", false)] {
            let mut x = fx(be, "disabled", None, |_| {}).await;
            x.intent(false).await;
            x.f.rule("\"name\":\"OpkgTun9\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"opkgtun9"}}}"#));
            x.iface(left, LABEL, "disabled");
            x.dev("opkgtun9", "amneziawg");
            x.iface("OpkgTun8", "дом", "disabled");
            x.iface("Wireguard8", "сосед [awgm:t-bbbbbb]", "disabled");
            x.w.ndms.ifaces().mark_dirty();
            match case {
                "creating" => x.owned(move |d, id| record::set_creating(d, id, Some(left.into()))).await,
                "unlinked" => x.owned(|d, id| record::set_link(d, id, None)).await,
                _ => {}
            }
            x.go();
            x.on(Event::Boot).await;
            assert_eq!(x.listed(left), !swept, "{be:?} {case}");
            // Одной командой: привязанное к лежащему роутер снимает сам.
            assert_eq!(x.steps(), if swept { vec![gone(left)] } else { vec![] }, "{be:?} {case}");
            assert!(["OpkgTun8", "Wireguard8", be.ndms()].iter().all(|i| x.listed(i)), "{be:?} {case}");
        }
    }
    let x = kernel_tunnel("running", Some("amneziawg"), |_| {}).await;
    x.iface("Wireguard5", LABEL, "disabled");
    assert_eq!(x.convert().await, Ok(()));
    assert_eq!(x.steps()[0], gone("Wireguard5"));
}
