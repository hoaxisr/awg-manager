use serde_json::{Value, json};

use super::*;
use crate::module::tests::{MINE, tunnel};

fn seen(t: Value, params: Option<Value>, engine: bool, phase: Option<Phase>) -> (Value, Value, Value) {
    let params = params.map(|p| serde_json::from_value(p).unwrap());
    let v = serde_json::to_value(view(serde_json::from_value(t).unwrap(), params.as_ref(), engine, phase)).unwrap();
    (v["state"].clone(), v["reason"].clone(), v["reasonCode"].clone())
}

// B53, B66. Мутации: переставить любые две проверки; причина ядра потеряна; код у `no_address` или `no_params`
// не тот, потерян код процесса, код у здорового состояния → красный.
#[test]
fn phobos_b53_state_names_the_first_thing_missing() {
    let key = || Some(json!({"key": "к"}));
    let mut lost = tunnel(MINE, true);
    (lost["endpoint"], lost["reason"]) = (Value::Null, json!("домен не найден"));
    let failed = || Some(Phase::Failed(Cause::PortBusy, "порт занят".into()));
    let cases = [
        (seen(tunnel(MINE, true), key(), true, Some(Phase::Running)), "running", Value::Null, Value::Null),
        (seen(tunnel(MINE, true), key(), true, Some(Phase::Starting)), "starting", Value::Null, Value::Null),
        (seen(tunnel(MINE, true), key(), true, None), "starting", Value::Null, Value::Null),
        (seen(tunnel(MINE, true), key(), false, failed()), "error", json!("порт занят"), json!("phobos.port_busy")),
        // Процесс ещё останавливается — туннель уже выключен.
        (seen(tunnel(MINE, false), key(), true, Some(Phase::Running)), "stopped", Value::Null, Value::Null),
        (seen(lost.clone(), key(), false, None), "no_engine", Value::Null, Value::Null),
        (seen(lost, key(), true, None), "no_address", json!("домен не найден"), json!("phobos.no_address")),
    ];
    for ((state, reason, code), want, why, cause) in cases {
        assert_eq!((state.as_str(), reason, code), (Some(want), why, cause));
    }
    let (state, reason, code) = seen(tunnel(MINE, false), None, false, None);
    assert_eq!((state, code), (json!("no_params"), json!("phobos.params_missing")));
    assert!(reason.as_str().unwrap().contains("импортируйте"), "{reason}");
}

// B58. Мутации: не смотреть на создателя; не смотреть на порт → красный.
#[test]
fn phobos_b58_own_is_a_relay_tunnel_of_this_module() {
    let with = |field: &str, value: Value| {
        let mut t = tunnel(MINE, true);
        t[field] = value;
        own(&serde_json::from_value(t).unwrap())
    };
    assert!(with("enabled", json!(false)));
    assert!(!with("relayPort", Value::Null));
    assert!(!with("createdBy", Value::Null));
    assert!(!with("createdBy", json!("shoes")));
}
