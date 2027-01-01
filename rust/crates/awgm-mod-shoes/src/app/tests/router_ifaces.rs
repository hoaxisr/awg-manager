//! Connections of the router: which are offered, what becomes of a lost one and
//! what their events do (B89-B91).

use super::*;

const WG: &str = "Wireguard0";

/// A connection of the router with `kernel` for its device.
pub(super) fn conn(id: &str, kernel: Option<&str>, changes: Value) -> Value {
    let whole = json!({"id": id, "type": "X", "description": "", "state": "up", "linkUp": true, "conf": "running",
                       "address": "", "kernel": kernel, "global": true, "own": false});
    with(whole, changes)
}

/// What the router has: these, beside the interface of the module, which the
/// harness would leave alone once the module makes it.
pub(super) fn router(h: &H, ifaces: &[Value]) {
    let mut own = iface("AWG Manager shoes [awgm:shoes/tun]");
    own["own"] = json!(true);
    let all = Value::Array(std::iter::once(own).chain(ifaces.iter().cloned()).collect());
    let f = h.fake.clone();
    let set = move || f.rule("GET", "/ndms/interfaces", 200, all.clone());
    set();
    h.fake.on("POST", "/ndms/interfaces", move |_| set());
}

pub(super) fn device(h: &H, name: &str, flags: &str) {
    let dir = h.path("net").join(name);
    std::fs::create_dir_all(&dir).expect("a directory");
    std::fs::write(dir.join("flags"), format!("{flags}\n")).expect("written");
}

fn changed(h: &H, id: &str, hook: HookName) {
    h.fake.emit(CoreEvent::IfaceChanged { id: id.into(), hook });
}

fn through(id: &str) -> Value {
    model(json!({"rules": [{"ipCidrs": ["203.0.113.0/24"], "target": {"iface": id}}]}))
}

/// A holder of the right whose traffic goes into `Wireguard0`, on `nwg0`.
async fn served() -> (H, Running) {
    let mut h = H::holder().await;
    h.store(&through(WG));
    device(&h, "nwg0", "0x10d1");
    router(&h, &[conn(WG, Some("nwg0"), json!({}))]);
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(state["unavailableTunnels"], json!([]));
    assert!(h.yaml().contains("bind_interface: \"nwg0\""), "{}", h.yaml());
    (h, m)
}

// B47, B89: whatever is missing, what was meant for the connection goes nowhere,
// and the state says which one it is. Mutations: a `kernel` that is null, or a
// device that is not in the kernel, taken for the id in lower case; a device
// whose flags do not suit bound to; the connection left out of the state: red.
#[tokio::test]
async fn b47_b89_a_lost_connection_is_never_direct() {
    let (mut h, m) = served().await;
    device(&h, "eth3", "0x1043");
    let lost = [
        vec![conn(WG, None, json!({}))],
        vec![],
        // The core still names it, the kernel does not have it.
        vec![conn(WG, Some("nwg9"), json!({}))],
        vec![conn(WG, Some("eth3"), json!({}))],
    ];
    for (n, ifaces) in lost.iter().enumerate() {
        router(&h, ifaces);
        changed(&h, WG, HookName::IfLayerChanged);
        h.events(1).await;
        let state = h.get("state").await.1;
        assert_eq!(state["unavailableTunnels"], json!(["iface:Wireguard0"]), "{n}");
        let yaml = h.yaml();
        assert!(yaml.contains("bind_interface: \"awgm.nolink\""), "{n}: {yaml}");
        assert!(yaml.contains("client_chain: \"via.iface:Wireguard0\""), "{n}: {yaml}");

        router(&h, &[conn(WG, Some("nwg0"), json!({}))]);
        changed(&h, WG, HookName::IfCreated);
        h.events(1).await;
        assert!(h.yaml().contains("bind_interface: \"nwg0\""), "{n}");
    }
    h.serving().await;
    assert_eq!(h.starts().len(), 1);
    // The name of the device is nowhere in the data.
    assert!(!h.data().to_string().contains("nwg"));
    assert_eq!(m.stop().await, exit::OK);
}

// B91: another device after the connection was made again is one reload; the same
// one is none. Mutations: no hook but `ifdestroyed` heard; a reload on every
// event: red.
#[tokio::test]
async fn b91_a_new_name_of_the_device_reloads_once() {
    let (h, m) = served().await;
    h.settled(1).await;
    for hook in [HookName::IfLayerChanged, HookName::IfIpChanged, HookName::IfCreated] {
        changed(&h, WG, hook);
    }
    h.events(1).await;
    assert_eq!(h.hups(), 0);
    device(&h, "nwg4", "0x10d1");
    router(&h, &[conn(WG, Some("nwg4"), json!({}))]);
    changed(&h, WG, HookName::IfIpChanged);
    h.settled(2).await;
    assert!(h.yaml().contains("bind_interface: \"nwg4\""));
    changed(&h, WG, HookName::IfIpChanged);
    h.events(1).await;
    assert_eq!((h.hups(), h.starts().len()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B91: the hooks of an interface nobody uses do nothing but B95, the unused one a
// tunnel of the same model sits beside too. A used one is told to the page.
// Mutation: a convergence, or a publication, for any interface: red.
#[tokio::test]
async fn b91_a_foreign_interface_is_no_reason() {
    let (mut h, m) = served().await;
    h.settled(1).await;
    let (yaml, data) = (mtime(&h.path("run/shoes.yaml")), mtime(&h.path("data/shoes.json")));
    while h.published.try_recv().is_ok() {}
    let (asked, read) = (h.count("GET /exclusive"), h.count("GET /ndms/interfaces"));
    for id in ["Wireguard1", "Bridge0", "Wireguard", "iface:Wireguard0", "OpkgTun0"] {
        for hook in [HookName::IfCreated, HookName::IfLayerChanged, HookName::IfIpChanged] {
            changed(&h, id, hook);
        }
    }
    h.events(1).await;
    // The two events of tunnels that `events` sends, and the addresses of the
    // router once for each hook (B95).
    assert_eq!(h.count("GET /exclusive"), asked + 2);
    assert!(h.count("GET /ndms/interfaces") <= read + 2 + 15);
    assert_eq!(h.hups(), 0);
    assert_eq!((mtime(&h.path("run/shoes.yaml")), mtime(&h.path("data/shoes.json"))), (yaml, data));
    assert_eq!(h.published.try_recv().ok(), None);
    changed(&h, WG, HookName::IfIpChanged);
    h.events(1).await;
    assert_eq!(h.published.try_recv().ok().as_deref(), Some("shoes.ifaces"));
    assert_eq!(m.stop().await, exit::OK);
}

// B90: what is offered and why the rest is refused, in a model and in a proxy
// alike. Mutations: any of the four conditions left out; one of the two flags not
// looked at; the refusal without its place: red.
#[tokio::test]
async fn b90_only_a_usable_connection_is_offered_and_taken() {
    let h = H::new().await;
    for (name, flags) in [("ppp0", "0x1051"), ("tap0", "0x1083"), ("nwg1", "0x90"), ("eth3", "0x1043"), ("odd", "x")] {
        device(&h, name, flags);
    }
    router(&h, &[
        conn("PPPoE0", Some("ppp0"), json!({"description": " Провайдер "})),
        conn("OpenVPN0", Some("tap0"), json!({"linkUp": false})),
        conn("Wireguard1", Some("nwg1"), json!({"own": true})),
        conn("Wireguard2", Some("nwg1"), json!({"global": false})),
        conn("L2TP0", None, json!({})),
        conn("GigabitEthernet1", Some("eth3"), json!({})),
        conn("SSTP0", Some("odd"), json!({})),
    ]);
    let m = h.started().await;
    assert_eq!(
        h.get("ifaces").await,
        (200, json!([{"id": "PPPoE0", "name": "Провайдер", "state": "running"},
                     {"id": "OpenVPN0", "name": "OpenVPN0", "state": "starting"}]))
    );
    let proxy = h.post("proxies", json!({"title": "One", "icon": null})).await.1;
    let proxy = format!("/api/m/shoes/proxies/{}", proxy["id"].as_str().expect("an id"));
    for (id, why) in [
        ("Wireguard1", "an interface of AWG Manager"),
        ("Wireguard2", "not a connection to the internet"),
        ("L2TP0", "no device"),
        ("GigabitEthernet1", "needs a gateway"),
        ("SSTP0", "needs a gateway"),
        ("PPPoE7", "the router has no interface PPPoE7"),
    ] {
        let (status, body) = h.put_model(&through(id)).await;
        assert_eq!((status, &body["code"]), (400, &json!("shoes.invalid_model")), "{id}: {body}");
        assert_eq!(body["details"]["field"], "rules[0].target");
        assert!(body["message"].as_str().is_some_and(|m| m.contains(why)), "{id}: {body}");
        let edit = json!({"uplink": format!("iface:{id}")}).to_string();
        let (status, body) = h.call("PUT", &proxy, &edit).await;
        assert_eq!((status, &body["code"]), (400, &json!("shoes.invalid_proxy")), "{id}: {body}");
        assert_eq!(body["details"]["field"], "uplink");
        assert!(body["message"].as_str().is_some_and(|m| m.contains(why)), "{id}: {body}");
    }
    assert_eq!(h.put_model(&through("PPPoE0")).await.0, 204);
    assert_eq!(h.data()["model"]["rules"][0]["target"], json!({"iface": "PPPoE0"}));
    let (status, taken) = h.call("PUT", &proxy, &json!({"uplink": "iface:OpenVPN0"}).to_string()).await;
    assert_eq!((status, &taken["uplink"]), (200, &json!("iface:OpenVPN0")));
    assert_eq!(m.stop().await, exit::OK);
}

// B42, B74, B90: a chosen connection that is of no use now stays where it is, and
// other edits are saved; the list shows it while the router has it. Mutations: a
// stored one refused; the list of the offered alone: red.
#[tokio::test]
async fn b90_a_chosen_connection_that_is_lost_stays() {
    let h = H::new().await;
    let mut one = proxy("p1", "manual", &["a"]);
    one["uplink"] = json!("iface:L2TP0");
    h.store_proxies(&through(WG), &[one], json!({}));
    device(&h, "eth3", "0x1043");
    let states = [
        (conn(WG, None, json!({"description": "Офис"})), "starting"),
        (conn(WG, None, json!({"description": "Офис", "conf": "disabled"})), "stopped"),
        (conn(WG, Some("eth3"), json!({"description": "Офис"})), "error"),
        (conn(WG, None, json!({"description": "Офис", "own": true, "global": false})), "starting"),
    ];
    let m = h.started().await;
    for (wg, state) in states {
        router(&h, &[wg]);
        let shown = json!([{"id": WG, "name": "Офис", "state": state}]);
        assert_eq!(h.get("ifaces").await, (200, shown));
    }
    router(&h, &[]);
    assert_eq!(h.get("ifaces").await, (200, json!([])));
    let mut other = through(WG);
    other["rules"][0]["ipCidrs"] = json!(["198.51.100.0/24"]);
    assert_eq!(h.put_model(&other).await, (204, Value::Null));
    assert_eq!(h.data()["model"]["rules"][0]["target"], json!({"iface": WG}));
    let edit = json!({"title": "Other", "uplink": "iface:L2TP0"}).to_string();
    let (status, body) = h.call("PUT", "/api/m/shoes/proxies/p1", &edit).await;
    assert_eq!((status, &body["title"], &body["uplink"]), (200, &json!("Other"), &json!("iface:L2TP0")), "{body}");
    assert_eq!(m.stop().await, exit::OK);
}

// B53, B89: nodes, tests and choices name a connection by its id and shoes by
// its tag. Mutations: `via.` left in `now`; the test sent to the id without
// `iface:`; the choice written as a tunnel: red.
#[tokio::test]
async fn b53_b89_a_connection_is_tested_and_chosen() {
    let mut h = H::holder().await;
    h.store(&model(json!({
        "groups": [{"tag": "auto", "kind": "selector", "members": [{"tunnel": "t-aaaaaa"}, {"iface": WG}]}],
        "rules": [{"domains": ["a.example"], "target": {"group": "auto"}}]
    })));
    device(&h, "nwg0", "0x10d1");
    router(&h, &[conn(WG, Some("nwg0"), json!({"description": "Офис"}))]);
    let engine = json!({"proxies": {
        "iface:Wireguard0": {"type": "Direct", "name": "x", "history": [{"time": "2026-01-01T00:00:00Z", "delay": 37}]},
        "auto": {"type": "Selector", "name": "auto", "now": "via.iface:Wireguard0",
                 "all": ["via.t-aaaaaa", "via.iface:Wireguard0"], "history": []}
    }});
    std::fs::write(h.path("proxies"), engine.to_string()).expect("written");
    let m = h.started().await;
    h.serving().await;
    let nodes = h.get("nodes").await.1;
    assert_eq!(nodes["tunnels"][1], json!({"id": "iface:Wireguard0", "name": "Офис", "delayMs": 37}));
    let auto = json!({"tag": "auto", "kind": "selector", "now": "iface:Wireguard0", "members": ["t-aaaaaa", "iface:Wireguard0"]});
    assert_eq!(nodes["groups"], json!([auto]));

    let tested = h.post("delay", json!({"iface": WG})).await;
    assert_eq!(tested.0, 200, "{tested:?}");
    assert_eq!(h.post("delay", json!({"iface": "Wireguard5"})).await.0, 404);
    assert_eq!(h.post("delay", json!({"iface": WG, "tunnel": "t-aaaaaa"})).await.0, 400);
    assert_eq!(h.post("select", json!({"group": "auto", "iface": WG})).await.0, 204);
    assert_eq!(h.data()["choices"], json!({"auto": {"iface": WG}}));
    let asked: Vec<(String, String)> = h.controller.try_iter().collect();
    let sent = |start: &str| asked.iter().find(|(r, _)| r.starts_with(start)).unwrap_or_else(|| panic!("{asked:?}"));
    sent("GET /proxies/iface%3AWireguard0/delay?");
    assert_eq!(sent("PUT /proxies/auto").1, json!({"name": "via.iface:Wireguard0"}).to_string());
    assert_eq!(m.stop().await, exit::OK);
}

// R124: what the router changes silently is seen by a person who asks anew; the
// events do not ask so. Mutations: `fresh` not passed to the core; passed always:
// red.
#[tokio::test]
async fn b89_a_fresh_list_is_asked_of_the_core_only_for_a_person() {
    let h = H::new().await;
    router(&h, &[]);
    let m = h.started().await;
    let asked = || {
        let all = h.fake.requests().into_iter();
        let mut queries: Vec<String> = all.filter(|r| r.path == "/ndms/interfaces" && r.method == "GET").map(|r| r.query).collect();
        queries.pop().expect("asked")
    };
    assert_eq!(h.get("ifaces").await.0, 200);
    assert_eq!(asked(), "");
    assert_eq!(h.get("ifaces?fresh=true").await.0, 200);
    assert_eq!(asked(), "fresh=true");
    assert_eq!(m.stop().await, exit::OK);
}
