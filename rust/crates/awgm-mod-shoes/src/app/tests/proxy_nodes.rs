//! Узлы прокси в контроллере: что о них отвечает модуль, замеры и выбор
//! (B83-B86).

use super::*;
use crate::link::node_key;

fn key(name: &str) -> String {
    node_key("s1", name)
}

/// The names shoes has of the nodes of a proxy.
fn names(id: &str, nodes: &[&str]) -> Vec<String> {
    nodes.iter().map(|name| format!("px.{id}.{}", key(name))).collect()
}

/// What `/proxies` of the controller answers: the groups with their members,
/// the member in use and that for UDP, and the leaves with UDP and one test.
fn answers(h: &H, groups: &[(&str, &[String], &str, Option<&str>)], leaves: &[(&str, bool, u16)]) {
    let mut proxies = serde_json::Map::new();
    for (name, all, now, udp_now) in groups {
        let mut group = json!({"type": "Selector", "all": all, "now": now, "udp": true, "history": []});
        if let Some(udp_now) = udp_now {
            group["udpNow"] = json!(udp_now);
        }
        proxies.insert((*name).to_owned(), group);
    }
    for (name, udp, delay) in leaves {
        let history = json!([{"time": "2026-12-29T10:00:00+00:00", "delay": delay}]);
        proxies.insert((*name).to_owned(), json!({"type": "Trojan", "udp": udp, "history": history}));
    }
    std::fs::write(h.path("proxies"), json!({ "proxies": proxies }).to_string()).expect("written");
}

/// What the controller was asked besides reads of its status and lists.
fn asked(h: &H) -> Vec<(String, String)> {
    h.controller
        .try_iter()
        .filter(|(request, _)| request.starts_with("PUT ") || request.contains("/delay?"))
        .collect()
}

fn put(id: &str, name: &str) -> (String, String) {
    (format!("PUT /proxies/px.{id}"), json!({"name": format!("px.{id}.{}", key(name))}).to_string())
}

/// shoes serving `proxies` under `model`.
async fn serving(model_of: Value, proxies: &[Value]) -> (H, Running) {
    let mut h = H::holder().await;
    h.store_proxies(&model(model_of), proxies, json!({}));
    let m = h.started().await;
    h.serving().await;
    h.settled(1).await;
    asked(&h);
    (h, m)
}

fn all_of(h: &H, id: &str, nodes: &[&str]) {
    let all = names(id, nodes);
    let now = all[0].clone();
    answers(h, &[(&format!("px.{id}"), &all, &now, None)], &[]);
}

// B83: прокси с именами, узлы — те, что у shoes, с задержкой и UDP; участники
// группы — id туннелей и прокси; имена контроллера наружу не идут. Мутации:
// `udp` не доходит; `now` — имя shoes; участник-прокси пропадает; заглушка
// группы названа узлом: красный.
#[tokio::test]
async fn b83_nodes_of_proxies_and_groups() {
    let groups = json!({"groups": [{"tag": "auto", "kind": "selector",
        "members": [{"tunnel": "t-aaaaaa"}, {"proxy": "p2"}]}]});
    let proxies = [proxy("p1", "manual", &["a", "b"]), proxy("p2", "fastest", &["c"]), proxy("p3", "manual", &[])];
    let (h, m) = serving(groups, &proxies).await;
    let (one, two) = (names("p1", &["a", "b"]), names("p2", &["c"]));
    let none = vec!["px.p3.none".to_owned()];
    let members = vec!["via.t-aaaaaa".to_owned(), "px.p2".to_owned()];
    answers(
        &h,
        &[
            ("auto", &members, "px.p2", None),
            ("px.p1", &one, &one[1], None),
            ("px.p2", &two, &two[0], Some(&two[0])),
            ("px.p3", &none, &none[0], None),
        ],
        &[(&one[0], false, 0), (&one[1], true, 73), (&two[0], true, 9)],
    );
    let (status, nodes) = h.get("nodes").await;
    assert_eq!(status, 200, "{nodes}");
    let node = |name: &str, delay: Value, udp: bool| {
        json!({"key": key(name), "name": name, "delayMs": delay, "udp": udp})
    };
    assert_eq!(
        nodes["proxies"],
        json!([
            {"id": "p1", "name": "p1", "now": key("b"), "udpNow": null,
             "nodes": [node("a", Value::Null, false), node("b", json!(73), true)]},
            {"id": "p2", "name": "p2", "now": key("c"), "udpNow": key("c"), "nodes": [node("c", json!(9), true)]},
            {"id": "p3", "name": "p3", "now": null, "udpNow": null, "nodes": []}
        ])
    );
    assert_eq!(
        nodes["groups"][0],
        json!({"tag": "auto", "kind": "selector", "now": "p2", "members": ["t-aaaaaa", "p2"]})
    );
    assert!(!nodes.to_string().contains("px.") && !nodes.to_string().contains("example"), "{nodes}");
    assert_eq!(h.post("delay", json!({"group": "auto"})).await.0, 200);
    assert_eq!(m.stop().await, exit::OK);
}

// B84: замеры спрашивают только узлы, что есть у shoes; выключенный,
// негодный и чужой узел не проверяется. Мутации: все узлы из данных; узел без
// проверки по данным или по контроллеру: красный.
#[tokio::test]
async fn b84_delay_of_a_node_and_of_all() {
    let mut one = proxy("p1", "manual", &["a", "b", "off", "late"]);
    one["disabled"] = json!([key("off")]);
    one["sources"][0]["nodes"].as_array_mut().expect("nodes")
        .push(json!({"name": "bad", "item": {"link": "trojan://p@:1"}}));
    let (mut h, m) = serving(json!({}), &[one]).await;
    // `late` is not with shoes yet.
    all_of(&h, "p1", &["a", "b"]);
    let ask = |name: &str| format!("GET /proxies/px.p1.{}/delay?", key(name));
    assert_eq!(
        h.post("delay", json!({"proxy": "p1", "node": key("a")})).await,
        (200, json!({"outcome": "ok", "delayMs": 57}))
    );
    let sent = asked(&h);
    assert!(sent.len() == 1 && sent[0].0.starts_with(&ask("a")), "{sent:?}");
    assert_eq!(
        h.post("delay", json!({"proxy": "p1"})).await,
        (200, json!({"members": {(key("a")): 57, (key("b")): 57}}))
    );
    let mut sent: Vec<String> = asked(&h).into_iter().map(|(request, _)| request).collect();
    sent.sort();
    let mut wanted = [ask("a"), ask("b")];
    wanted.sort();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().zip(&wanted).all(|(sent, wanted)| sent.starts_with(wanted)), "{sent:?}");

    for (node, status, code) in [
        (key("off"), 400, "shoes.node_unused"),
        (key("bad"), 400, "shoes.node_unused"),
        (key("late"), 400, "shoes.node_unused"),
        (key("gone"), 404, "shoes.no_node"),
    ] {
        let (got, body) = h.post("delay", json!({"proxy": "p1", "node": node})).await;
        assert_eq!((got, &body["code"]), (status, &json!(code)), "{body}");
    }
    let (got, body) = h.post("delay", json!({"proxy": "p9"})).await;
    assert_eq!((got, &body["code"]), (404, &json!("shoes.no_proxy")), "{body}");
    for wrong in [json!({"node": key("a")}), json!({"proxy": "p1", "group": "auto"})] {
        assert_eq!(h.post("delay", wrong).await.0, 400);
    }
    assert_eq!(asked(&h), []);
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    h.state_where(|s| s["ready"] == false).await;
    let (got, body) = h.post("delay", json!({"proxy": "p1"})).await;
    assert_eq!((got, &body["code"]), (409, &json!("shoes.not_running")), "{body}");
    assert_eq!(m.stop().await, exit::OK);
}

// B85: выбор узла идёт в shoes и в файл, объявляется и переживает перезапуск;
// участник-прокси выбирается в группе. Мутации: выбор не записан; не объявлен;
// принят у автоматического прокси, для выключенного узла; `{group, proxy}` не
// разобран: красный.
#[tokio::test]
async fn b85_a_node_and_a_proxy_are_chosen() {
    let groups = json!({"groups": [{"tag": "auto", "kind": "selector",
        "members": [{"tunnel": "t-aaaaaa"}, {"proxy": "p2"}]}]});
    let mut one = proxy("p1", "manual", &["a", "b", "off"]);
    one["disabled"] = json!([key("off")]);
    let (mut h, m) = serving(groups, &[one, proxy("p2", "first", &["c"])]).await;
    all_of(&h, "p1", &["a", "b"]);
    let mut told = h.hits("POST", "/events");
    let choice = |node: String| json!({"proxy": "p1", "node": node});
    assert_eq!(h.post("select", choice(key("b"))).await, (204, Value::Null));
    assert_eq!(asked(&h), [put("p1", "b")]);
    assert_eq!(h.data()["proxies"][0]["chosen"], key("b"));
    within("the publication", async {
        while told.recv().await.expect("an event").body["resource"] != "shoes.proxies" {}
    })
    .await;
    assert_eq!(h.get("proxies").await.1[0]["chosen"], key("b"));

    assert_eq!(h.post("select", json!({"group": "auto", "proxy": "p2"})).await.0, 204);
    assert_eq!(asked(&h), [("PUT /proxies/auto".to_owned(), json!({"name": "px.p2"}).to_string())]);
    assert_eq!(h.data()["choices"], json!({"auto": {"proxy": "p2"}}));

    for (body, status, code) in [
        (json!({"proxy": "p2", "node": key("c")}), 400, "shoes.not_selectable"),
        (choice(key("off")), 400, "shoes.node_unused"),
        (choice(key("gone")), 404, "shoes.no_node"),
        (json!({"proxy": "p9", "node": key("a")}), 404, "shoes.no_proxy"),
        (json!({"group": "auto", "proxy": "p1"}), 404, "not_found"),
        (json!({"group": "auto", "proxy": "p2", "tunnel": "t-aaaaaa"}), 400, "invalid_body"),
        (json!({"proxy": "p1"}), 400, "invalid_body"),
    ] {
        let (got, answer) = h.post("select", body).await;
        assert_eq!((got, &answer["code"]), (status, &json!(code)), "{answer}");
    }
    assert_eq!(asked(&h), []);
    assert_eq!(m.stop().await, exit::OK);

    // As the core does before a start.
    std::fs::remove_dir_all(h.path("run")).expect("removed");
    std::fs::create_dir(h.path("run")).expect("made");
    std::fs::remove_file(h.path("given")).expect("removed");
    h.controller = controller(h.path("run"), Arc::clone(&h.streams));
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.given()["selected"]["px.p1"], format!("px.p1.{}", key("b")));
    assert_eq!(m.stop().await, exit::OK);
}

// B85: пока туннель выхода пропал, узлов у shoes нет: выбор пишется, а shoes
// получает его, когда узлы вернутся. Мутации: PUT узла, которого у shoes нет;
// выбор не передан после перезагрузки; передан, пока узлов нет: красный.
#[tokio::test]
async fn b85_a_choice_made_without_the_uplink_reaches_shoes_when_it_is_back() {
    let mut one = proxy("p1", "manual", &["a", "b"]);
    one["uplink"] = json!("t-aaaaaa");
    let (h, m) = serving(json!({"fallback": {"proxy": "p1"}}), &[one]).await;
    h.fake.rule("GET", "/tunnels", 200, tunnels(&[("t-aaaaaa", None)]));
    let none = vec!["px.p1.none".to_owned()];
    answers(&h, &[("px.p1", &none, &none[0], None)], &[]);
    h.events(1).await;
    h.settled(2).await;
    assert!(!h.yaml().contains("b.example"), "{}", h.yaml());
    assert_eq!(h.post("select", json!({"proxy": "p1", "node": key("b")})).await.0, 204);
    assert_eq!(h.data()["proxies"][0]["chosen"], key("b"));
    assert_eq!(asked(&h), []);
    // A reload with the uplink still lost: there is nothing to tell.
    let other = model(json!({"fallback": {"proxy": "p1"}, "suppressHttps": true}));
    assert_eq!(h.put_model(&other).await.0, 204);
    h.settled(2).await;
    assert_eq!(asked(&h), []);

    h.fake.rule("GET", "/tunnels", 200, tunnels(&[("t-aaaaaa", Some("nwg0"))]));
    all_of(&h, "p1", &["a", "b"]);
    h.events(1).await;
    h.settled(2).await;
    assert_eq!(asked(&h), [put("p1", "b")]);
    assert_eq!(m.stop().await, exit::OK);
}

// B85: выбор, не записанный в файл, забирается у shoes. Мутация: без возврата:
// красный.
#[tokio::test]
async fn b85_a_node_that_is_not_written_is_taken_back() {
    let (h, m) = serving(json!({}), &[proxy("p1", "manual", &["a", "b"])]).await;
    all_of(&h, "p1", &["a", "b"]);
    // Nothing can be renamed onto a directory that is not empty.
    std::fs::remove_file(h.path("data/shoes.json")).expect("removed");
    std::fs::create_dir_all(h.path("data/shoes.json/x")).expect("made");
    let (status, body) = h.post("select", json!({"proxy": "p1", "node": key("b")})).await;
    assert_eq!((status, &body["code"]), (500, &json!("internal")), "{body}");
    assert_eq!(asked(&h), [put("p1", "b"), put("p1", "a")]);
    assert_eq!(m.stop().await, exit::OK);
}
