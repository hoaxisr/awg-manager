//! Интерфейс модуля как подключение для политик доступа (B99).

use super::router_ifaces::{conn, device, router};
use super::*;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// Роутер, который помнит `ip global` и маршрут по умолчанию и показывает их в настройках.
#[derive(Clone, Default)]
struct Ways {
    global: Arc<AtomicBool>,
    route: Arc<AtomicBool>,
    /// Снятие маршрута «проходит», но маршрут стоит.
    stuck: Arc<AtomicBool>,
}

impl Ways {
    fn serve(h: &H) -> Ways {
        let ways = Ways::default();
        let (this, fake) = (ways.clone(), h.fake.clone());
        h.fake.on("POST", "/ndms/write", move |r| {
            for cmd in of_policy(r.body["cmds"].as_array().expect("commands")) {
                let (global, route) = (&cmd["interface"]["OpkgTun0"]["ip"]["global"], &cmd["ip"]["route"]);
                if global.is_object() {
                    this.global.store(global["no"].is_null(), SeqCst);
                } else if route["no"].is_null() || !this.stuck.load(SeqCst) {
                    this.route.store(route["no"].is_null(), SeqCst);
                }
            }
            this.show(&fake);
        });
        let fake = h.fake.clone();
        h.fake.on("DELETE", "/ndms/interfaces", move |_| fake.rule("GET", "/ndms/interfaces", 200, json!([])));
        ways
    }

    fn show(&self, fake: &FakeCore) {
        let global = self.global.load(SeqCst).then(|| json!({"order": 2, "priority": 1}));
        let settings = global.map_or(json!({}), |global| json!({"ip": {"global": global}}));
        fake.rule("GET", "/ndms/rci/show/rc/interface/OpkgTun0", 200, settings);
        let mine = json!({"default": true, "interface": "PPPoE0", "comment": "awgm shoes"});
        let ours = json!({"default": true, "interface": "OpkgTun0", "index": 3, "comment": "awgm shoes"});
        let routes: Vec<Value> = [mine].into_iter().chain(self.route.load(SeqCst).then_some(ours)).collect();
        fake.rule("GET", "/ndms/rci/ip/route", 200, json!(routes));
    }

    fn stand(&self) -> (bool, bool) {
        (self.global.load(SeqCst), self.route.load(SeqCst))
    }
}

/// Команды о политике среди `cmds`.
fn of_policy(cmds: &[Value]) -> Vec<Value> {
    let about = |c: &&Value| c["interface"]["OpkgTun0"]["ip"]["global"].is_object() || c["ip"]["route"]["default"] == true;
    cmds.iter().filter(about).cloned().collect()
}

fn global(value: Value) -> Value {
    json!({"interface": {"OpkgTun0": {"ip": {"global": value}}}})
}

fn way(rest: Value) -> Value {
    json!({"ip": {"route": with(json!({"default": true, "interface": "OpkgTun0"}), rest)}})
}

fn both_on() -> [Value; 2] {
    [global(json!({"priority": 1})), way(json!({"comment": "awgm shoes"}))]
}

fn both_off() -> [Value; 2] {
    [way(json!({"no": true})), global(json!({"no": true}))]
}

fn policy(enabled: bool, rest: Value) -> Value {
    model(json!({"policy": {"enabled": enabled, "rest": rest}}))
}

/// Держатель права с включённым переключателем, который роутер уже исполнил.
async fn switched_on() -> (H, Ways, Running) {
    let mut h = H::holder().await;
    h.store(&policy(true, json!({"tunnel": "t-aaaaaa"})));
    let ways = Ways::serve(&h);
    let m = h.started().await;
    h.serving().await;
    h.settled(1).await;
    (h, ways, m)
}

// B15, B99. Мутации: писать, не глядя на роутер; не смотреть на `global`; не смотреть на маршрут; `rest` не в файле
// движка → красный.
#[tokio::test]
async fn b99_two_commands_once_and_a_lost_line_comes_back() {
    let (h, ways, m) = switched_on().await;
    assert_eq!(of_policy(&h.commands()), both_on());
    let yaml = h.yaml();
    assert!(yaml.ends_with("- conditions: {any_destination: true}\n      client_chain: \"via.t-aaaaaa\"\n"), "{yaml}");

    let before = h.commands().len();
    h.events(2).await;
    assert_eq!(h.commands().len(), before);

    for (line, lost) in [(&ways.global, 0), (&ways.route, 1)] {
        let before = h.commands().len();
        line.store(false, SeqCst);
        ways.show(&h.fake);
        h.events(1).await;
        assert_eq!(h.commands()[before..], [both_on()[lost].clone()]);
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B99. Мутации: выключение сносит интерфейс; снимает `global`; забывает записанный интерфейс; снятие переключателя без
// права интерфейс оставляет; сносит, не сняв маршрута → красный.
#[tokio::test]
async fn b99_a_disable_keeps_the_interface_until_the_switch_goes() {
    let (h, ways, m) = switched_on().await;
    let before = h.commands().len();
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!((h.count("DELETE /ndms/interfaces/OpkgTun0"), ways.stand()), (0, (true, true)));
    assert_eq!(h.route_changes(before), ["-198.18.0.0/255.254.0.0"]);
    assert_eq!(h.data()["owned"], json!({"tun": "OpkgTun0", "routes": [], "ntp": []}));
    assert_eq!(h.count("DELETE /exclusive"), 1);

    h.fake.rule("GET", "/exclusive", 200, json!({"group": "routing"}));
    h.events(1).await;
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 0);
    assert_eq!(h.put_model(&policy(false, json!({"tunnel": "t-aaaaaa"}))).await.0, 204);
    h.events(2).await;
    assert_eq!((h.count("DELETE /ndms/interfaces/OpkgTun0"), ways.stand().1), (1, false));
    assert_eq!(h.data()["owned"]["tun"], Value::Null);
    assert_eq!(m.stop().await, exit::OK);
}

// B99. Мутации: `global` раньше маршрута; не снимать при работающем модуле; снимать на каждом событии; снос интерфейса;
// `rest` в файле движка при снятом переключателе → красный.
#[tokio::test]
async fn b99_the_switch_goes_while_shoes_runs() {
    let (h, ways, m) = switched_on().await;
    let before = h.commands().len();
    assert_eq!(h.put_model(&policy(false, json!({"tunnel": "t-aaaaaa"}))).await.0, 204);
    h.settled(2).await;
    assert_eq!(h.commands()[before..], both_off());
    assert_eq!((ways.stand(), h.count("DELETE /ndms/interfaces/OpkgTun0")), ((false, false), 0));
    assert!(!h.yaml().contains("t-aaaaaa"), "{}", h.yaml());
    let reads = h.count("GET /ndms/rci/ip/route");
    h.events(2).await;
    assert_eq!(h.count("GET /ndms/rci/ip/route"), reads);
    assert_eq!(m.stop().await, exit::OK);
}

// B49, B99. Мутации: не перечитать после снятия; отказ не в `lastError`; ошибка остаётся после удачи → красный.
#[tokio::test]
async fn b99_what_the_router_did_not_do_is_said() {
    let (mut h, ways, m) = switched_on().await;
    ways.stuck.store(true, SeqCst);
    assert_eq!(h.put_model(&policy(false, json!("direct"))).await.0, 204);
    let state = h.state_where(|s| s["lastError"]["code"] == "shoes.policy_failed").await;
    assert_eq!((&state["ready"], ways.stand()), (&json!(true), (true, true)));
    ways.stuck.store(false, SeqCst);
    h.events(1).await;
    h.state_where(|s| s["lastError"] == Value::Null).await;
    assert_eq!(ways.stand(), (false, false));
    assert_eq!(m.stop().await, exit::OK);
}

// B99. Мутации: удаление модуля оставляет интерфейс; сносит его с маршрутом → красный.
#[tokio::test]
async fn b99_uninstall_takes_all_of_it() {
    let (h, ways, m) = switched_on().await;
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(ways.stand(), (true, true));
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!((h.count("DELETE /ndms/interfaces/OpkgTun0"), ways.stand().1), (1, false));
    assert_eq!(h.data()["owned"]["tun"], Value::Null);
}

// B50, B99. Запись чужого роутера. Мутация: при включённом переключателе записанное остаётся за модулем → красный.
#[tokio::test]
async fn b99_an_interface_of_somebody_else_is_not_kept() {
    let h = H::new().await;
    let data = json!({"schema": SCHEMA, "model": policy(true, json!("direct")), "owned": {"tun": "OpkgTun0", "routes": []}});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([iface("somebody else's")]));
    let m = h.started().await;
    assert_eq!((h.commands(), &h.data()["owned"]["tun"]), (vec![], &Value::Null));
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B42, B47, B49, B99. Мутации: `rest` без проверки; проверка только при включённом; сохранённый туннель, которого больше
// нет, отвергнут; он не назван неработающим; назван при снятом переключателе → красный.
#[tokio::test]
async fn b99_the_rest_is_checked_like_the_target_of_a_rule() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    for rest in [json!({"group": "gone"}), json!({"proxy": "gone"}), json!({"tunnel": "t-gone22"}), json!({"iface": "Wireguard7"})] {
        for enabled in [true, false] {
            let (status, answer) = h.put_model(&policy(enabled, rest.clone())).await;
            assert_eq!((status, &answer["details"]["field"]), (400, &json!("policy.rest")), "{rest} {answer}");
        }
    }
    let rest = json!({"tunnel": "t-aaaaaa"});
    assert_eq!(h.put_model(&policy(false, rest.clone())).await.0, 204);
    h.fake.rule("GET", "/tunnels", 200, tunnels(&[]));
    h.events(2).await;
    assert_eq!(h.get("state").await.1["unavailableTunnels"], json!([]));
    assert_eq!(h.put_model(&policy(true, rest)).await.0, 204);
    h.state_where(|s| s["unavailableTunnels"] == json!(["t-aaaaaa"])).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B90, B99. Подключение при снятом переключателе. Мутации: выходы `rest` не прочитаны у роутера; пропавшее
// подключение не показано → красный.
#[tokio::test]
async fn b99_a_connection_is_kept_for_a_switch_that_is_off() {
    let h = H::new().await;
    device(&h, "nwg0", "0x10d1");
    router(&h, &[conn("Wireguard0", Some("nwg0"), json!({}))]);
    let m = h.started().await;
    let answer = h.put_model(&policy(false, json!({"iface": "Wireguard0"}))).await;
    assert_eq!(answer.0, 204, "{answer:?}");
    router(&h, &[conn("Wireguard0", None, json!({}))]);
    assert_eq!(h.get("ifaces").await.1[0]["id"], "Wireguard0");
    assert_eq!(m.stop().await, exit::OK);
}
