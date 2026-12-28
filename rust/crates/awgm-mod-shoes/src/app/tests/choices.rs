//! Выбор участника группы и замеры задержки (B34, B49, B53).

use super::*;

// B49: the page shows the choice of a selector whether shoes runs or not: the
// one the user made while the group has it, else the first member.
#[tokio::test]
async fn b49_choices_are_in_the_state_without_shoes() {
    let h = H::new().await;
    let groups = |auto: &[&str]| {
        model(json!({"groups": [
            {"tag": "auto", "kind": "selector", "members": members(auto)},
            {"tag": "untouched", "kind": "selector", "members": members(&["t-bbbbbb", "t-aaaaaa"])},
            {"tag": "best", "kind": "urlTest", "members": members(&["t-aaaaaa"])}
        ]}))
    };
    let data = json!({"schema": SCHEMA, "model": groups(&["t-aaaaaa", "t-bbbbbb"]),
                      "owned": {"tun": null, "routes": []},
                      "choices": {"auto": {"tunnel": "t-bbbbbb"}, "best": {"tunnel": "t-aaaaaa"}, "gone": {"tunnel": "t-aaaaaa"}}});
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let m = h.started().await;
    let state = h.get("state").await.1;
    assert_eq!((&state["right"]["held"], &state["running"]), (&json!(false), &json!(false)));
    assert_eq!(
        state["choices"],
        json!({"auto": {"tunnel": "t-bbbbbb"}, "untouched": {"tunnel": "t-bbbbbb"}})
    );
    assert_eq!(h.put_model(&groups(&["t-aaaaaa"])).await.0, 204);
    assert_eq!(
        h.get("state").await.1["choices"],
        json!({"auto": {"tunnel": "t-aaaaaa"}, "untouched": {"tunnel": "t-bbbbbb"}})
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B34: the run directory is empty at every start of the module, so the choice
// of a selector is in the data file and shoes gets it from there. A choice
// stays while its group is not in the model.
#[tokio::test]
async fn b34_a_choice_survives_a_restart_of_the_module() {
    use std::os::unix::fs::PermissionsExt;
    let mut h = H::holder().await;
    let grouped = model(json!({
        "groups": [{"tag": "auto", "kind": "selector", "members": members(&["t-aaaaaa", "t-bbbbbb"])}],
        "fallback": {"group": "auto"}
    }));
    h.store(&grouped);
    let m = h.started().await;
    h.serving().await;
    assert_eq!(
        std::fs::read_to_string(h.path("given")).expect("written"),
        ""
    );
    let choice = json!({"group": "auto", "tunnel": "t-bbbbbb"});
    assert_eq!(h.post("select", choice).await.0, 204);
    assert_eq!(h.data()["choices"], json!({"auto": {"tunnel": "t-bbbbbb"}}));
    assert_eq!(m.stop().await, exit::OK);

    // As the core does before a start.
    std::fs::remove_dir_all(h.path("run")).expect("removed");
    std::fs::create_dir(h.path("run")).expect("made");
    std::fs::remove_file(h.path("given")).expect("removed");
    h.controller = controller(h.path("run"), Arc::clone(&h.streams));
    let m = h.started().await;
    h.serving().await;
    let given = std::fs::read_to_string(h.path("given")).expect("written");
    assert_eq!(
        serde_json::from_str::<Value>(&given).expect("json"),
        json!({"version": 1, "selected": {"auto": "via.t-bbbbbb"}})
    );
    let mode = std::fs::metadata(h.path("run/selections.json"))
        .expect("there")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);

    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    assert_eq!(h.data()["choices"], json!({"auto": {"tunnel": "t-bbbbbb"}}));
    assert_eq!(m.stop().await, exit::OK);
}

// B53: tunnels by id, the choice of a group without `via.`, tests and selection.
#[tokio::test]
async fn b53_nodes_delay_and_select() {
    let mut h = H::holder().await;
    h.store(&model(json!({
        "groups": [{"tag": "auto", "kind": "selector", "members": members(&["t-aaaaaa", "t-bbbbbb"])},
                   {"tag": "best", "kind": "urlTest", "members": members(&["t-aaaaaa"])}],
        "fallback": {"group": "auto"}
    })));
    let m = h.started().await;
    h.serving().await;
    let (status, nodes) = h.get("nodes").await;
    assert_eq!(status, 200, "{nodes}");
    assert_eq!(
        nodes["tunnels"],
        json!([{"id": "t-aaaaaa", "name": "name of t-aaaaaa", "delayMs": 41},
               {"id": "t-bbbbbb", "name": null, "delayMs": null}])
    );
    assert_eq!(
        nodes["groups"][0],
        json!({"tag": "auto", "kind": "selector", "now": "t-aaaaaa", "members": ["t-aaaaaa", "t-bbbbbb"]})
    );
    assert!(!nodes.to_string().contains("via."));
    assert_eq!(
        h.post("delay", json!({"tunnel": "t-aaaaaa"})).await,
        (200, json!({"outcome": "ok", "delayMs": 57}))
    );
    assert_eq!(
        h.post(
            "delay",
            json!({"group": "auto", "url": "http://x.example/"})
        )
        .await,
        (200, json!({"members": {"t-aaaaaa": 12}}))
    );
    assert_eq!(h.post("delay", json!({"tunnel": "t-zzzzzz"})).await.0, 404);
    assert_eq!(h.post("delay", json!({})).await.0, 400);
    while h.controller.try_recv().is_ok() {}
    assert_eq!(
        h.post("select", json!({"group": "auto", "tunnel": "t-bbbbbb"}))
            .await,
        (204, Value::Null)
    );
    assert_eq!(
        h.controller.try_recv().expect("a request"),
        (
            "PUT /proxies/auto".to_owned(),
            r#"{"name":"via.t-bbbbbb"}"#.to_owned()
        )
    );
    let (status, body) = h
        .post("select", json!({"group": "best", "tunnel": "t-aaaaaa"}))
        .await;
    assert_eq!(
        (status, &body["code"]),
        (400, &json!("shoes.not_selectable"))
    );
    assert_eq!(
        h.post("select", json!({"group": "auto", "tunnel": "t-zzzzzz"}))
            .await
            .0,
        404
    );
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    let (status, body) = h.get("nodes").await;
    assert_eq!((status, &body["code"]), (409, &json!("shoes.not_running")));
    assert_eq!(m.stop().await, exit::OK);
}

// B53: another window learns of a choice: there is nothing else to tell it.
#[tokio::test]
async fn b53_select_publishes_state() {
    let mut h = H::holder().await;
    h.store(&model(json!({
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null},
        "groups": [{"tag": "auto", "kind": "selector", "members": members(&["t-aaaaaa", "t-bbbbbb"])}]
    })));
    let m = h.started().await;
    h.serving().await;
    h.events(1).await;
    // What another window reads when it is told.
    let (tx, mut told) = mpsc::unbounded_channel();
    let data = h.path("data/shoes.json");
    h.fake.on("POST", "/events", move |r| {
        let data: Value =
            serde_json::from_slice(&std::fs::read(&data).expect("a file")).expect("json");
        // The card of an event before may still be on its way.
        if r.body["resource"] != manager::CARD {
            let _ = tx.send((r.body["resource"].clone(), data["choices"].clone()));
        }
    });
    let choice = json!({"group": "auto", "tunnel": "t-bbbbbb"});
    assert_eq!(h.post("select", choice).await.0, 204);
    assert_eq!(
        told.try_recv(),
        Ok((json!("shoes.state"), json!({"auto": {"tunnel": "t-bbbbbb"}})))
    );
    assert_eq!(
        h.get("state").await.1["choices"],
        json!({"auto": {"tunnel": "t-bbbbbb"}})
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B34: a choice that cannot be written is taken back in shoes, so the state
// says what is in use; when shoes refuses that, the answer says so.
#[tokio::test]
async fn b34_a_choice_that_is_not_written_is_undone() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    // Nothing can be renamed onto a directory that is not empty.
    std::fs::remove_file(h.path("data/shoes.json")).expect("removed");
    std::fs::create_dir_all(h.path("data/shoes.json/x")).expect("made");
    while h.controller.try_recv().is_ok() {}
    let first = json!({"group": "auto", "tunnel": "t-aaaaaa"});
    let put = |tunnel: &str| ("PUT /proxies/auto".to_owned(), json!({"name": format!("via.{tunnel}")}).to_string());
    let (status, body) = h.post("select", first.clone()).await;
    assert_eq!((status, &body["code"]), (500, &json!("internal")), "{body}");
    let message = body["message"].as_str().expect("text");
    assert!(message.contains("t-bbbbbb stays in use"), "{message}");
    let sent: Vec<_> = h.controller.try_iter().collect();
    assert_eq!(sent, [put("t-aaaaaa"), put("t-bbbbbb")]);
    assert_eq!(h.get("state").await.1["choices"], json!({"auto": {"tunnel": "t-bbbbbb"}}));

    std::fs::write(h.path("stuck"), "via.t-bbbbbb").expect("written");
    let (status, body) = h.post("select", first).await;
    assert_eq!((status, &body["code"]), (500, &json!("shoes.choice_not_kept")), "{body}");
    let message = body["message"].as_str().expect("text");
    assert!(message.contains("t-aaaaaa is in use until"), "{message}");
    assert_eq!(m.stop().await, exit::OK);
}

// B34: a choice waits until the one before it is written, so that shoes and the
// file end with the same one.
#[tokio::test]
async fn b34_choices_are_made_one_at_a_time() {
    let mut h = H::holder().await;
    chosen(&h);
    let m = h.started().await;
    h.serving().await;
    let choose = |tunnel: &str| h.post("select", json!({"group": "auto", "tunnel": tunnel}));
    std::fs::write(h.path("hold"), "").expect("written");
    let (one, other) = tokio::join!(choose("t-aaaaaa"), async {
        h.asked("PUT /proxies/auto").await;
        // The answer to the first comes when the second is in the module.
        let (other, ()) = tokio::join!(choose("t-bbbbbb"), async {
            for _ in 0..3 {
                assert_eq!(h.get("state").await.0, 200);
            }
            std::fs::remove_file(h.path("hold")).expect("removed");
        });
        other
    });
    assert_eq!((one.0, other.0), (204, 204));
    let at_put: Value =
        serde_json::from_slice(&std::fs::read(h.path("at_put")).expect("a file")).expect("json");
    assert_eq!(at_put["choices"], json!({"auto": {"tunnel": "t-aaaaaa"}}));
    assert_eq!(h.data()["choices"], json!({"auto": {"tunnel": "t-bbbbbb"}}));
    assert_eq!(m.stop().await, exit::OK);
}

// B53: a group checks its members under their `via.` names, `POST delay` a
// tunnel under its own; the delay is that of the latest test of both.
#[tokio::test]
async fn b53_delay_comes_from_group_checks() {
    let mut h = H::holder().await;
    h.store(&model(json!({
        "groups": [{"tag": "best", "kind": "urlTest", "members": members(&["t-aaaaaa", "t-bbbbbb", "t-cccccc", "t-dddddd"])}]
    })));
    let node = |tests: &[(&str, u16)]| {
        let history: Vec<Value> = tests
            .iter()
            .map(|(second, delay)| {
                json!({"time": format!("2026-12-24T10:00:{second}+00:00"), "delay": delay})
            })
            .collect();
        json!({"type": "Direct", "history": history})
    };
    let proxies = json!({"proxies": {
        "t-aaaaaa": node(&[]), "via.t-aaaaaa": node(&[("01", 80), ("02", 42)]),
        "t-bbbbbb": node(&[("01", 80)]), "via.t-bbbbbb": node(&[("01.5", 43)]),
        "t-cccccc": node(&[("03", 44)]), "via.t-cccccc": node(&[("02.123456", 80)]),
        // The latest test failed.
        "t-dddddd": node(&[("01", 80)]), "via.t-dddddd": node(&[("02", 0)])
    }});
    std::fs::write(h.path("proxies"), proxies.to_string()).expect("written");
    let m = h.started().await;
    h.serving().await;
    let nodes = h.get("nodes").await.1;
    let delays: Vec<&Value> = nodes["tunnels"]
        .as_array()
        .expect("tunnels")
        .iter()
        .map(|t| &t["delayMs"])
        .collect();
    assert_eq!(delays, [&json!(42), &json!(43), &json!(44), &Value::Null]);
    assert_eq!(m.stop().await, exit::OK);
}
