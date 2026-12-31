//! Файл данных из резервной копии другого роутера: названного в нём здесь нет, либо оно чужое.

use super::*;

/// Правила ведут в туннель и подключение, которых нет. `OpkgTun9` из `owned` есть, но не модуля.
fn restored(h: &H) {
    let target = |net: &str, target: Value| json!({"ipCidrs": [net], "target": target});
    let rules = [target("203.0.113.0/24", json!({"tunnel": "t-gone22"})), target("198.51.100.0/24", json!({"iface": "Wireguard7"}))];
    let data = json!({"schema": SCHEMA, "model": model(json!({ "rules": rules })), "choices": {"gone": {"tunnel": "t-gone22"}},
                      "owned": {"tun": "OpkgTun9", "routes": ["203.0.113.0/24"], "ntp": NTP[..1]}});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let mut foreign = iface("somebody else's");
    foreign["id"] = json!("OpkgTun9");
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([foreign]));
    h.fake.rule("GET", "/ndms/rci/ntp", 200, json!({}));
    let refusal = json!({"code": "not_owned", "message": "foreign"});
    h.fake.rule("DELETE", "/ndms/interfaces/OpkgTun9", 403, refusal);
}

/// Команды роутеру, где назван `OpkgTun9`.
fn foreign_commands(h: &H) -> Vec<Value> {
    h.commands().into_iter().filter(|c| c.to_string().contains("OpkgTun9")).collect()
}

// B50. Мутация: снимать записанное, не спросив, чей интерфейс → красный.
#[tokio::test]
async fn b50_a_record_of_another_router_is_dropped_without_the_right() {
    let h = H::new().await;
    restored(&h);
    let m = h.started().await;
    assert_eq!(h.commands(), Vec::<Value>::new());
    assert_eq!(h.get("state").await.1["lastError"], Value::Null);
    let owned = &h.data()["owned"];
    assert_eq!((&owned["tun"], &owned["routes"], &owned["ntp"]), (&Value::Null, &json!([]), &json!([])));
    assert_eq!(m.stop().await, exit::OK);
}

// B50. Мутация: взять записанный интерфейс, не спросив, чей он → красный.
#[tokio::test]
async fn b50_the_holder_makes_its_own_interface_whatever_was_restored() {
    let mut h = H::holder().await;
    restored(&h);
    let m = h.started().await;
    assert_eq!(h.serving().await["interface"]["id"], "OpkgTun0");
    assert_eq!(h.data()["owned"]["tun"], "OpkgTun0");
    assert_eq!((foreign_commands(&h), h.count("DELETE /ndms/interfaces/OpkgTun9")), (vec![], 0));
    assert_eq!(m.stop().await, exit::OK);
}

// B57. Мутация: снимать записанное, не спросив, чей интерфейс → красный.
#[tokio::test]
async fn b57_uninstall_leaves_an_interface_of_somebody_else() {
    let h = H::new().await;
    restored(&h);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(foreign_commands(&h), Vec::<Value>::new());
}

// B50. Метка, которой список ядра ещё не знает: интерфейс свой. Мутации: спросить прежний список; принять свой за
// чужой → красный.
#[tokio::test]
async fn b50_an_interface_without_a_label_in_the_old_list_is_still_removed() {
    let h = H::new().await;
    restored(&h);
    h.fake.rule("DELETE", "/ndms/interfaces/OpkgTun9", 204, Value::Null);
    let fake = h.fake.clone();
    h.fake.on("GET", "/ndms/interfaces", move |r| {
        let mut own = iface(if r.query.is_empty() { "" } else { "AWG Manager shoes [awgm:shoes/tun]" });
        own["id"] = json!("OpkgTun9");
        fake.rule("GET", "/ndms/interfaces", 200, json!([own]));
    });
    let m = h.started().await;
    assert_eq!((h.count("DELETE /ndms/interfaces/OpkgTun9"), foreign_commands(&h).len()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}
