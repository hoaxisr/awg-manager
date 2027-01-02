//! Манифест, запуск и остановка модуля (B38–B40, B52, B54).

use super::*;

// B38. Mutations: another resource in the manifest or the code, a right more
// or less, another title, lock, page or menu item: red.
#[test]
fn b38_the_manifest_matches_the_code() {
    let m = Manifest::parse(&stamp(include_bytes!("../../../manifest.json"), VERSION).expect("stamps"))
        .expect("valid");
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(m.resources, [manager::MODEL, manager::STATE, manager::CARD, manager::PROXIES, manager::IFACES]);
    assert_eq!(
        m.capabilities,
        [
            Capability::TunnelsRead,
            Capability::NdmsRead,
            Capability::NdmsWrite
        ]
    );
    assert_eq!(m.shares, [crate::shared::CONNECTIONS, crate::shared::entry::ENTRY]);
    assert_eq!(m.reads, [crate::autolist::SITES]);
    assert_eq!(m.schema, SCHEMA);
    let v: Value = serde_json::from_slice(include_bytes!("../../../manifest.json")).expect("json");
    assert_eq!(
        v["executors"],
        json!([{"name": "shoes", "path": "bin/shoes"}])
    );
    assert_eq!(
        v["exclusive"],
        json!({"group": "routing", "locks": [{"path": "/tmp/firc/fircd.lock", "title": "FIRC"}]})
    );
    let lock = &v["exclusive"]["locks"][0];
    assert_eq!(Firc::default().lock.to_str(), lock["path"].as_str());
    assert_eq!(crate::firc::TITLE, lock["title"]);
    assert_eq!(
        v["menu"],
        json!([
            {"section": "rules", "id": "engine", "href": "/engine/shoes",
             "label": {"ru": "Маршрутизация", "en": "Routing"}, "order": 10},
            {"section": "internet", "id": "proxy", "href": "/engine/shoes/proxy",
             "label": {"ru": "Прокси", "en": "Proxies"}, "order": 200}
        ])
    );
    // The user looks for the component by the name of its page; the engine tells it from FIRC (ADR-0025).
    assert_eq!(v["title"], json!({"ru": "Маршрутизация и прокси (Shoes)", "en": "Routing and proxies (Shoes)"}));
    assert_eq!(m.ui.routes, ["/engine/shoes"]);
    assert!(m.diagnostics);
    // `main` knows the word (tests/uninstall.rs).
    assert!(m.release);
}

// B39: the frame is wired in.
#[tokio::test]
async fn shoes_is_wired() {
    let nowhere = || Firc {
        program: "/nonexistent/fircd".into(),
        config: "/nonexistent/firc.conf".into(),
        lock: "/nonexistent/fircd.lock".into(),
    };
    let netfilter = || Netfilter { iptables: "/nonexistent/iptables".into(), hooks: "/nonexistent/netfilter.d".into(), ..Netfilter::default() };
    let run = |get, stop| run(get, nowhere(), netfilter(), PathBuf::from("/nonexistent/net"), right_time, stop);
    wired(async || H::new().await.rig, run, "/api/m/shoes/state").await;
}

// B54. Mutation: `api::router` without `routes::same_version`: red.
#[tokio::test]
async fn b54_another_version_is_refused() {
    let rules = one_rule().to_string();
    let writes = [
        ("GET", "/api/m/shoes/card", ""),
        ("POST", "/api/m/shoes/enable", ""),
        ("POST", "/api/m/shoes/disable", ""),
        ("PUT", "/api/m/shoes/model", &*rules),
        ("POST", "/api/m/shoes/delay", r#"{"tunnel":"t-aaaaaa"}"#),
        ("POST", "/api/m/shoes/select", r#"{"group":"auto","tunnel":"t-aaaaaa"}"#),
    ];
    let h = H::new().await;
    foreign_core(&h, h.started().await, "/api/m/shoes/state", &writes).await;
}

// B39, B43. Without the right nothing is started or made.
#[tokio::test]
async fn b39_start_order_without_the_right() {
    let h = H::new().await;
    let m = h.started().await;
    assert_eq!(
        h.requests(),
        [
            "GET /events",
            "GET /exclusive",
            "GET /ndms/interfaces",
            "POST /ready"
        ]
    );
    assert_eq!(m.stop().await, exit::OK);
    assert!(h.starts().is_empty());
}

// B49, B52: the DNS address for clients is there before the first enable and
// after a disable, without an interface.
#[tokio::test]
async fn b52_the_dns_address_is_told_while_routing_is_off() {
    let h = H::new().await;
    let m = h.started().await;
    give_the_right(&h);
    for enabled in [false, true] {
        if enabled {
            assert_eq!(h.post("enable", json!({})).await.0, 204);
            assert!(h.get("state").await.1["interface"].is_object());
            assert_eq!(h.post("disable", json!({})).await.0, 204);
        }
        let state = h.get("state").await.1;
        assert_eq!(
            (&state["running"], &state["interface"]),
            (&json!(false), &Value::Null)
        );
        assert_eq!(state["clientDns"], "172.18.0.2");
        // The section of the diagnostics report is the same.
        assert_eq!(h.call("GET", awgm_proto::DIAGNOSTICS_PATH, "").await, (200, state));
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B39. SIGTERM stops shoes and leaves the interface, the routes and the right.
#[tokio::test]
async fn b39_stop_leaves_the_interface_and_the_right() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    assert!(alive(&h.starts()[0]));
    assert_eq!(m.stop().await, exit::OK);
    assert!(!alive(&h.starts()[0]));
    assert!(!h.requests().iter().any(|r| r.starts_with("DELETE")));
    assert!(h.commands().iter().all(|c| c["ip"]["route"]["no"] != true));
}

// B39. A request whose body never comes does not hold the exit up. Mutation:
// `server.close().await`: the test hangs.
#[tokio::test]
async fn b39_a_request_in_flight_does_not_delay_the_exit() {
    let h = H::new().await;
    let m = h.started().await;
    let mut client = UnixStream::connect(h.path("m.sock")).expect("the module listens");
    write!(
        client,
        "PUT /api/m/shoes/model HTTP/1.1\r\nhost: localhost\r\n{HEADER_CORE_VERSION}: {VERSION}\r\n\
         content-length: 2\r\nexpect: 100-continue\r\n\r\n"
    )
    .expect("sent");
    // The answer comes when the handler asks for the body.
    let (client, asked) = tokio::task::spawn_blocking(move || {
        let mut asked = [0; 25];
        client.read_exact(&mut asked).expect("an answer");
        (client, asked)
    })
    .await
    .expect("no panic");
    assert_eq!(&asked, b"HTTP/1.1 100 Continue\r\n\r\n");
    assert_eq!(m.stop().await, exit::OK);
    drop(client);
}

// B39. Mutation: the module starts with the defaults: red.
#[tokio::test]
async fn b39_a_bad_data_file_ends_the_start() {
    let h = H::new().await;
    let cases = [
        (r#"{"schema":1,"model":"#, "строка 1"),
        (r#"{"schema":4}"#, "schema 4"),
        (r#"{"schema":1,"enabled":true}"#, "enabled"),
    ];
    let run = |get, stop| run(get, h.firc(), netfilter(&h.d), h.path("net"), right_time, stop);
    refuses_bad_data(&h, run, &cases).await;
}

// B40: a line of shoes keeps its own prefix.
#[test]
fn b40_lines_of_shoes_are_journal_lines() {
    let (tx, rx) = std::sync::mpsc::channel();
    let host = manager::test_host(tx, &[]);
    awgm_proto::log::take_lines();
    host.log("I shoes: Servers ready");
    assert_eq!(awgm_proto::log::take_lines(), ["I shoes: Servers ready"]);
    assert!(rx.try_recv().is_err());
}

// B87. Mutations: a line of shoes reaches the journal with the server of a node;
// the name of a list is read after the hiding; its error is not hidden: red.
#[test]
fn b87_lines_of_shoes_do_not_name_the_servers() {
    let spec = crate::link::parse("trojan://s3cretpass@node.example:443").expect("a link");
    let node = crate::config::ProxyNode { key: "k".to_owned(), host: spec.host, port: spec.port, proto: spec.proto };
    let group = crate::config::ProxyGroup { id: "p1".to_owned(), kind: crate::config::GroupKind::Selector, uplink: None, nodes: vec![node] };
    let (tx, rx) = std::sync::mpsc::channel();
    let host = manager::test_host(tx, &[group]);
    awgm_proto::log::take_lines();
    host.log("I shoes: Failed to connect to a.test:80: node.example:443 refused s3cretpass");
    assert_eq!(awgm_proto::log::take_lines(), ["I shoes: Failed to connect to a.test:80: px.p1.k:443 refused ***"]);
    assert!(rx.try_recv().is_err());
    // A list may be named as a password is: its name is looked up as it is.
    host.log("W shoes: rule bootstrap s3cretpass: node.example refused");
    let Ok(manager::Msg::ListFailed { name, error }) = rx.try_recv() else { panic!("no message of the list") };
    assert_eq!((name.as_str(), error.as_str()), ("s3cretpass", "px.p1.k refused"));
}
