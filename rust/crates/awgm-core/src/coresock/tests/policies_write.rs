//! `/policies`: правка. Подделка ведёт политики и устройства как роутер (`awgm_devkit::fake`).

use super::policies::*;
use super::*;
use crate::tunnel::world::{test_held, test_holds};
use awgm_proto::policies::{DevicesSet, PolicyEdit, PolicyRev};

fn permit(id: &str, order: usize) -> Value {
    json!({"ip": {"policy": {"Policy0": {"permit": {"global": true, "interface": id, "order": order}}}}})
}

fn deny(id: &str) -> Value {
    json!({"ip": {"policy": {"Policy0": {"permit": {"global": true, "interface": id, "no": true}}}}})
}

fn device(mac: &str, policy: Value) -> Value {
    json!({"ip": {"hotspot": {"host": {"mac": mac, "policy": policy}}}})
}

/// Разрешённые на роутере сейчас.
fn live(c: &Cx, name: &str) -> String {
    let list = c.f.policies(|m| m[name]["permit"].as_array().cloned()).unwrap();
    list.iter().filter(|e| e["no"] != true).map(|e| e["interface"].as_str().unwrap()).collect::<Vec<_>>().join(" ")
}

async fn want(c: &Cx, exits: &[&str]) -> PolicyEdit {
    PolicyEdit { rev: c.policy("Policy0").await.rev, exits: Some(exits.iter().map(|e| (*e).to_owned()).collect()), ..PolicyEdit::default() }
}

// Таблица запретов плана: каждый отказ — до первой команды. Мутации: любая из проверок снята → команда ушла или ответ
// другой, красный.
#[tokio::test]
async fn refusals_send_no_command() {
    let c = cx_policies(&[WAN]).await;
    set_policy(&c.f, "germany-vpn", "Германия", &[WAN]);
    set_policy(&c.f, "Policy1", "Сегмент", &[WAN]);
    c.f.set_device(MAC, "Ноутбук", Some("Policy0"));
    c.f.hotspot(|h| h.segments.push(("Bridge1".into(), "Policy1".into())));
    c.f.set_iface("Bridge0", json!({"global": false}));
    let (r0, r1, foreign) = (c.policy("Policy0").await.rev, c.policy("Policy1").await.rev, c.policy("germany-vpn").await.rev);
    let long = "я".repeat(129);
    let put = |v: Value| ("PUT", "/policies/Policy0", v);
    let cases = [
        // Политики нет: команда её создала бы.
        (("PUT", "/policies/Policy7", json!({"rev": r0, "description": "x"})), (404, "not_found"), Value::Null),
        (("DELETE", "/policies/Policy7", json!({"rev": r0})), (404, "not_found"), Value::Null),
        // Завёл не веб-интерфейс.
        (("PUT", "/policies/germany-vpn", json!({"rev": foreign, "exits": [LTE]})), (403, "not_owned"), Value::Null),
        (("DELETE", "/policies/germany-vpn", json!({"rev": foreign})), (403, "not_owned"), Value::Null),
        // Выход: нет такого, не `ip global`, дважды. Годный сосед по списку тоже не ушёл.
        (put(json!({"rev": r0, "exits": [LTE, "Wireguard88"]})), (400, "invalid_body"), json!({"field": "exits"})),
        (put(json!({"rev": r0, "description": "x", "exits": [LTE, "Bridge0"]})), (400, "invalid_body"), json!({"field": "exits"})),
        (put(json!({"rev": r0, "exits": [LTE, LTE]})), (400, "invalid_body"), json!({"field": "exits"})),
        // Последний выход при устройстве и при сегменте.
        (put(json!({"rev": r0, "description": "x", "exits": []})), (409, "policies.last_exit"), Value::Null),
        (("PUT", "/policies/Policy1", json!({"rev": r1, "exits": []})), (409, "policies.last_exit"), Value::Null),
        // Политику изменили.
        (put(json!({"rev": "0", "exits": [LTE], "empty": true})), (409, "conflict"), json!({"policy": c.policy("Policy0").await})),
        (("DELETE", "/policies/Policy0", json!({"rev": "0"})), (409, "conflict"), json!({"policy": c.policy("Policy0").await})),
        // Устройство — к политике, которой нет, и к чужой; годный сосед не ушёл.
        (("PUT", "/policies/devices", json!({"set": {MAC: "Policy1", "02:00:00:00:00:0b": "Policy7"}})), (404, "not_found"), Value::Null),
        (("PUT", "/policies/devices", json!({"set": {MAC: "germany-vpn"}})), (403, "not_owned"), Value::Null),
        (("PUT", "/policies/devices", json!({"set": {"02:00:00:00:00:0z": null}})), (400, "invalid_body"), json!({"field": "set"})),
        (("PUT", "/policies/devices", json!({"set": {"02:00:00:00:00": null}})), (400, "invalid_body"), json!({"field": "set"})),
        // Описание.
        (("POST", "/policies", json!({"description": " "})), (400, "invalid_body"), json!({"field": "description"})),
        (("POST", "/policies", json!({"description": "a\nb"})), (400, "invalid_body"), json!({"field": "description"})),
        (("POST", "/policies", json!({"description": long})), (400, "invalid_body"), json!({"field": "description"})),
        (put(json!({"rev": r0, "description": "a\u{7f}"})), (400, "invalid_body"), json!({"field": "description"})),
        (put(json!({"rev": r0, "exit": []})), (400, "invalid_body"), Value::Null),
    ];
    for ((method, path, body), want, details) in cases {
        let (s, v) = c.call(method, path, "po", body.clone()).await;
        assert_eq!((s, err(&v)), want, "{method} {path} {body}: {v}");
        assert_eq!(v["details"], details, "{method} {path} {body}");
        let (s, v) = c.call(method, path, "hello", body).await;
        assert_eq!((s, err(&v)), (403, "capability_missing"), "{method} {path}: {v}");
    }
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
}

// Мутации: номер не первый свободный; удержание прежней политики с тем же номером осталось; кириллица или 256 байт —
// отказ; место сверх 64 → красный.
#[tokio::test]
async fn create_takes_the_first_free_number() {
    let c = cx_policies(&[WAN]).await;
    set_policy(&c.f, "Policy2", "", &[]);
    test_held(&c.w, T, WG, &[("Policy0", 0), ("Policy1", 0)]).await;
    let core = c.core("po");
    let make = async |d: &str| core.create_policy(&awgm_proto::policies::CreatePolicy { description: d.into() }).await;
    let name = "я".repeat(128);
    assert_eq!(make(&format!(" {name} ")).await.unwrap().name, "Policy1");
    assert_eq!(cmds(&c.f), [json!({"ip": {"policy": {"Policy1": {"description": name}}}})]);
    assert_eq!(test_holds(&c.w, T), [("Policy0".to_owned(), 0)]);
    assert_eq!(make("Дети и гости").await.unwrap().name, "Policy3");
    assert_eq!(c.policy("Policy3").await.title, "Дети и гости");
    for n in 4..64 {
        set_policy(&c.f, &format!("Policy{n}"), "", &[]);
    }
    c.f.clear();
    let (s, v) = c.call("POST", "/policies", "po", json!({"description": "x"})).await;
    assert_eq!((s, err(&v), cmds(&c.f)), (503, "unavailable", vec![]));
}

// Только разница: сначала поставить, потом снять; повтор — ни одной команды. Мутации: команда на каждый выход; снятие
// раньше; описание без перемены → красный.
#[tokio::test]
async fn edit_sends_only_the_difference() {
    let c = cx_policies(&[LTE, WAN]).await;
    let core = c.core("po");
    let mut e = want(&c, &[WAN, WG]).await;
    e.description = Some("Дети".into());
    let now = core.edit_policy("Policy0", &e).await.unwrap();
    assert_eq!(cmds(&c.f), [permit(WG, 2), deny(LTE)]);
    assert_eq!((exits(&now), live(&c, "Policy0")), ("PPPoE0 Wireguard2".into(), "PPPoE0 Wireguard2".into()));
    c.f.clear();
    e.rev = now.rev.clone();
    e.standalone = Some(false);
    assert_eq!(core.edit_policy("Policy0", &e).await.unwrap(), now);
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    let e = PolicyEdit { rev: now.rev, description: Some("Гости".into()), standalone: Some(true), ..PolicyEdit::default() };
    let now = core.edit_policy("Policy0", &e).await.unwrap();
    assert_eq!((now.title.as_str(), now.standalone, exits(&now).as_str()), ("Гости", true, "PPPoE0 Wireguard2"));
    core.edit_policy("Policy0", &PolicyEdit { rev: now.rev, standalone: Some(false), ..PolicyEdit::default() }).await.unwrap();
    let fields = |v: Value| json!({"ip": {"policy": {"Policy0": v}}});
    assert_eq!(cmds(&c.f), [fields(json!({"description": "Гости", "standalone": true})), fields(json!({"standalone": {"no": true}}))]);
}

// Удержанный туннель команд не получает: меняется его место в записи. Мутации: команда по удержанному; место — среди
// стоящих, а не в полном списке; место соседа с учётом удержанного (роутер отвергнет); убранный остаётся удержанным;
// чужая политика в записи тронута → красный.
#[tokio::test]
async fn held_tunnel_moves_in_the_record() {
    let c = cx_policies(&[LTE, WAN]).await;
    test_held(&c.w, T, WG, &[("Policy0", 1), ("Policy1", 4)]).await;
    let core = c.core("po");
    assert_eq!(exits(&c.policy("Policy0").await), "UsbLte0 (Wireguard2) PPPoE0");
    let held = |place: u32| vec![("Policy0".to_owned(), place), ("Policy1".to_owned(), 4)];
    let now = core.edit_policy("Policy0", &want(&c, &[LTE, WAN, WG]).await).await.unwrap();
    assert_eq!((exits(&now).as_str(), test_holds(&c.w, T), cmds(&c.f)), ("UsbLte0 PPPoE0 (Wireguard2)", held(2), vec![]));
    let now = core.edit_policy("Policy0", &want(&c, &[WG, WAN, LTE]).await).await.unwrap();
    assert_eq!((exits(&now).as_str(), test_holds(&c.w, T)), ("(Wireguard2) PPPoE0 UsbLte0", held(0)));
    assert_eq!((cmds(&c.f).len(), live(&c, "Policy0").as_str()), (1, "PPPoE0 UsbLte0"));
    c.f.clear();
    let now = core.edit_policy("Policy0", &want(&c, &[WAN, LTE]).await).await.unwrap();
    assert_eq!((exits(&now).as_str(), cmds(&c.f)), ("PPPoE0 UsbLte0", vec![]));
    assert_eq!(test_holds(&c.w, T), held(0)[1..]);
}

// Отказ посередине: поставленное остаётся, дальше ничего не идёт, в ответе — отказ и какой политика стала; повтор с её
// `rev` доводит. Мутации: продолжать после отказа; нет `policy`; откат → красный.
#[tokio::test]
async fn refusal_halfway_is_finished_by_a_repeat() {
    let c = cx_policies(&[LTE]).await;
    c.f.rule(r#""interface":"Wireguard2""#, Reply::Status("занято"));
    let (s, v) = c.call("PUT", "/policies/Policy0", "po", json!(want(&c, &[WAN, WG]).await)).await;
    assert_eq!((s, err(&v), v["message"].as_str().unwrap()), (502, "ndms_rejected", "занято"));
    assert_eq!(v["details"]["errors"], json!([{"message": "занято"}]));
    assert_eq!(v["details"]["policy"], json!(c.policy("Policy0").await));
    assert_eq!((cmds(&c.f), live(&c, "Policy0").as_str()), (vec![permit(WAN, 0), permit(WG, 1)], "PPPoE0 UsbLte0"));
    c.f.clear_rules();
    let (s, v) = c.call("PUT", "/policies/Policy0", "po", json!(want(&c, &[WAN, WG]).await)).await;
    assert_eq!((s, live(&c, "Policy0").as_str()), (200, "PPPoE0 Wireguard2"), "{v}");
    c.f.rule("permit", Reply::Lost);
    let (s, v) = c.call("PUT", "/policies/Policy0", "po", json!(want(&c, &[WG]).await)).await;
    assert_eq!((s, err(&v)), (504, "ndms_timeout"), "могло примениться: {v}");
}

// Согласие снимает последний выход; без устройств и сегментов оно не нужно. Мутации: `empty` не смотреть; требовать
// всегда → красный.
#[tokio::test]
async fn last_exit_goes_with_consent() {
    let c = cx_policies(&[WAN]).await;
    let core = c.core("po");
    core.edit_policy("Policy0", &want(&c, &[]).await).await.unwrap();
    core.edit_policy("Policy0", &want(&c, &[WAN]).await).await.unwrap();
    c.f.set_device(MAC, "Ноутбук", Some("Policy0"));
    let mut e = want(&c, &[]).await;
    e.empty = true;
    assert_eq!(exits(&core.edit_policy("Policy0", &e).await.unwrap()), "");
    assert_eq!(cmds(&c.f), [deny(WAN), permit(WAN, 0), deny(WAN)]);
}

// Мутации: удержание осталось — туннель вернулся бы в новую политику с этим номером; команда не одна → красный.
#[tokio::test]
async fn delete_forgets_held_tunnels() {
    let c = cx_policies(&[WAN]).await;
    c.f.set_device(MAC, "Ноутбук", Some("Policy0"));
    test_held(&c.w, T, WG, &[("Policy0", 0), ("Policy1", 1)]).await;
    let rev = c.policy("Policy0").await.rev;
    c.core("po").delete_policy("Policy0", &PolicyRev { rev }).await.unwrap();
    assert_eq!(cmds(&c.f), [json!({"ip": {"policy": {"Policy0": {"no": true}}}})]);
    assert_eq!(test_holds(&c.w, T), [("Policy1".to_owned(), 1)]);
    assert!(c.f.policies(|m| m.is_empty()));
}

// Уже стоящее не посылается; отказ одному не мешает остальным. Мутации: посылать всё; MAC как прислан; номер отказа не
// того устройства; текст прошивки про незарегистрированное → красный.
#[tokio::test]
async fn devices_follow_policies() {
    let c = cx_policies(&[WAN]).await;
    let (b, d, e) = ("02:00:00:00:00:0b", "02:00:00:00:00:0d", "02:00:00:00:00:0e");
    c.f.set_device(MAC, "Ноутбук", None);
    c.f.set_device(b, "Телефон", Some("Policy0"));
    c.f.set_device(e, "Часы", Some("Policy0"));
    let set = |all: &[(&str, Option<&str>)]| DevicesSet { set: all.iter().map(|(m, p)| ((*m).to_owned(), p.map(str::to_owned))).collect() };
    let core = c.core("po");
    let said = core.set_policy_devices(&set(&[("02:00:00:00:00:0A", Some("Policy0")), (b, Some("Policy0")), (d, Some("Policy0")), (e, None)])).await.unwrap();
    assert_eq!(cmds(&c.f), [json!([device(MAC, json!("Policy0")), device(d, json!("Policy0")), device(e, json!({"no": true}))])]);
    assert_eq!(serde_json::to_value(said).unwrap(), json!({"failed": [{"mac": d, "message": "сначала зарегистрируйте устройство в Keenetic"}]}));
    assert_eq!(c.policy("Policy0").await.devices, [MAC, b]);
    c.f.clear();
    assert!(core.set_policy_devices(&set(&[(MAC, Some("Policy0")), (e, None)])).await.unwrap().failed.is_empty());
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
}

// Под замком удержания — каждая правка: ни чтения, ни команды, пока его держат. Мутация: замок снят с любой → красный.
#[tokio::test]
async fn every_write_waits_for_hold() {
    let c = cx_policies(&[WAN]).await;
    c.f.set_device(MAC, "Ноутбук", None);
    let rev = c.policy("Policy0").await.rev;
    c.f.clear();
    let calls = [
        ("POST", "/policies", json!({"description": "x"})),
        ("PUT", "/policies/Policy0", json!({"rev": rev, "exits": [LTE, WAN]})),
        ("PUT", "/policies/devices", json!({"set": {MAC: "Policy0"}})),
        ("DELETE", "/policies/Policy0", json!({"rev": c.policy("Policy0").await.rev})),
    ];
    for (method, path, body) in calls {
        let turn = c.w.policy_lock.lock().await;
        c.f.clear();
        let mut call = std::pin::pin!(c.call(method, path, "po", body));
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut call).await.is_err(), "{method} {path}");
        assert!(c.f.requests().iter().all(|r| !r.path.contains("policy") && !r.path.contains("hotspot")), "{method} {path}");
        assert_eq!(cmds(&c.f), Vec::<Value>::new(), "{method} {path}");
        drop(turn);
        within(call).await;
    }
}

// Обход через `/ndms/write` закрыт, а политика своего интерфейса (сервер AmneziaWG) — нет. Мутация: фильтр не подключён
// или закрыл `ip hotspot` целиком → красный.
#[tokio::test]
async fn ndms_write_leaves_policies_to_core() {
    let c = cx_policies(&[WAN]).await;
    for cmd in [permit(WAN, 0), device(MAC, json!("Policy0")), json!({"parse": "no ip policy Policy0"})] {
        let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [cmd]})).await;
        assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    }
    assert_eq!(cmds(&c.f), Vec::<Value>::new());
    let own = json!({"ip": {"hotspot": {"policy": {"interface": "Wireguard5", "policy": "Policy0"}}}});
    let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [own]})).await;
    assert_eq!((s, cmds(&c.f)), (200, vec![own]), "{v}");
}
