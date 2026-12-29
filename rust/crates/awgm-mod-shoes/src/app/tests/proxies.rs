//! Прокси в работающей конфигурации (B34, B42, B47, B71).

use super::*;
use crate::link::node_key;

/// Записать данные с прокси `p1` (выбран второй узел, выход через туннель) и `p2`.
fn store(h: &H, model: &Value) {
    let node = |name: &str| json!({"name": name, "item": {"link": format!("trojan://p@{name}.example:443")}});
    let proxy = |id: &str, pick: &str, uplink: Value| {
        json!({"id": id, "title": id, "enabled": true, "pick": pick, "uplink": uplink, "disabled": [],
               "sources": [{"id": "s1", "subscription": null, "nodes": [node("a"), node("b")]}],
               "chosen": node_key("s1", "b")})
    };
    let proxies = [proxy("p1", "manual", json!("t-aaaaaa")), proxy("p2", "first", Value::Null)];
    let data = json!({"schema": SCHEMA, "model": model, "owned": {"tun": null, "routes": []}, "proxies": proxies,
                      "choices": {"auto": {"proxy": "p2"}}});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
}

fn through_p1() -> Value {
    model(json!({
        "groups": [{"tag": "auto", "kind": "selector", "members": [{"tunnel": "t-aaaaaa"}, {"proxy": "p2"}]}],
        "fallback": {"proxy": "p1"}
    }))
}

// B34, B71: выбранный узел движок получает перед запуском, в YAML его нет; у
// прокси, который выбирает сам, выбора нет. Мутации: `chosen` не записан; записан
// и для `first`; ключ без имени группы: красный.
#[tokio::test]
async fn b71_the_chosen_node_is_given_before_a_start() {
    let mut h = H::holder().await;
    store(&h, &through_p1());
    let m = h.started().await;
    h.serving().await;
    assert_eq!(
        h.given(),
        json!({"version": 1, "selected": {"auto": "px.p2", "px.p1": format!("px.p1.{}", node_key("s1", "b"))}})
    );
    let yaml = h.yaml();
    assert!(yaml.ends_with("client_chain: \"px.p1\"\n"), "{yaml}");
    assert_eq!(yaml.matches(&node_key("s1", "b")).count(), 2, "{yaml}");
    assert_eq!(m.stop().await, exit::OK);
}

// B45, B47: туннель прокси пропал — узлов в конфигурации нет и туннель назван в
// состоянии; вернулся — они есть. Мутации: `unavailable` только по модели; узлы
// остаются без туннеля: красный.
#[tokio::test]
async fn b47_an_uplink_that_goes_takes_the_nodes_with_it() {
    let mut h = H::holder().await;
    store(&h, &model(json!({"fallback": {"proxy": "p1"}})));
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(state["unavailableTunnels"], json!([]));
    let bound = "bind_interface: \"nwg0\"\n          address: \"b.example:443\"";
    assert!(h.yaml().contains(bound), "{}", h.yaml());
    h.fake.rule("GET", "/tunnels", 200, tunnels(&[("t-aaaaaa", None)]));
    h.events(1).await;
    assert_eq!(h.get("state").await.1["unavailableTunnels"], json!(["t-aaaaaa"]));
    let yaml = h.yaml();
    assert!(yaml.contains("\"px.p1.none\"") && !yaml.contains("\"px.p1.none\"\n          address"), "{yaml}");
    assert_eq!((yaml.matches("b.example").count(), h.hups()), (1, 1), "{yaml}");
    h.fake.rule("GET", "/tunnels", 200, tunnels(&[("t-aaaaaa", Some("nwg0"))]));
    h.events(1).await;
    assert!(h.yaml().contains(bound), "{}", h.yaml());
    assert_eq!((h.hups(), h.starts().len()), (2, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B42: `shoes check` получает модель с прокси и их туннелями; неизвестный прокси
// назван по месту. Мутации: проверка без прокси; без связей туннелей; без
// `knows_proxies` до сборки: красный.
#[tokio::test]
async fn b42_the_check_has_the_proxies_too() {
    let mut h = H::holder().await;
    store(&h, &model(json!({})));
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&through_p1()).await.0, 204);
    let checked = crate::process::ConfigFile::in_dir(&h.path("run/validate")).candidate();
    let checked = std::fs::read_to_string(checked).expect("checked");
    assert!(checked.contains("bind_interface: \"nwg0\"\n          address: \"a.example:443\""), "{checked}");
    let member = json!({"groups": [{"tag": "one", "kind": "fallback", "members": [{"proxy": "p1"}, {"proxy": "p3"}]}]});
    let (status, body) = h.put_model(&model(member)).await;
    assert_eq!((status, &body["details"]), (400, &json!({"field": "groups[0].members"})), "{body}");
    assert_eq!(m.stop().await, exit::OK);
}
