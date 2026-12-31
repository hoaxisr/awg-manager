//! Диагностика: проверки, ход и файл отчёта.

use super::*;
use crate::ndms::hooks::HookKind;
use crate::sys::clock::unix_now;
use crate::sys::exec::{Recorder, Reply as Run};
use awgm_net::wgnl::{FakeWg, PeerStat};
use crate::testutil::Reply;

const VIA_WAN: &str = "192.0.2.1 via 10.1.1.1 dev ppp0 src 203.0.113.9";
const CLEAN: &str = "default dev ppp0 scope link\n10.8.0.0/24 dev nwg2 proto kernel";

struct Dx {
    x: Hx,
    p: Arc<FakeProbe>,
    rec: Arc<Recorder>,
    wg: Arc<FakeWg>,
}

/// Роутер с интернетом через `ppp0` и исправный поднятый туннель `UP`.
async fn dx(routes: &'static str, get: &'static str) -> Dx {
    let (p, rec, wg) = (Arc::new(FakeProbe::default()), Arc::new(Recorder::default()), Arc::new(FakeWg::default()));
    p.answer(Duration::ZERO, None);
    p.dated(unix_now());
    rec.rule("route get", Run::Ok(get));
    rec.rule("-4 route show", Run::Ok(routes));
    let x = hx_prep(Some(&p), |f, w| {
        f.rule("\"name\":\"PPPoE0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"ppp0"}}}"#));
        w.ndms.ifaces().apply(Hook {
            kind: HookKind::IfLayerChanged,
            id: "PPPoE0".into(),
            system_name: "ppp0".into(),
            layer: "ipv4".into(),
            level: "running".into(),
            address: String::new(),
        });
        (w.run, w.wg) = (rec.clone(), wg.clone());
        for dev in ["ppp0", "nwg2"] {
            std::fs::create_dir_all(w.sysfs.join(dev)).unwrap();
            std::fs::write(w.sysfs.join(dev).join("mtu"), "1420\n").unwrap();
        }
        for (name, v) in [("all", "0\n"), ("nwg2", "2\n")] {
            let d = w.proc.join("sys/net/ipv4/conf").join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("rp_filter"), v).unwrap();
        }
    })
    .await;
    let d = Dx { x, p, rec, wg };
    d.handshake(Some(unix_now()));
    let mut wans = d.x.t.wans();
    awgm_devkit::within("WAN не виден", wans.wait_for(|w| w.now.is_some())).await.unwrap();
    d
}

impl Dx {
    fn handshake(&self, at: Option<u64>) {
        let peer = PeerStat { public_key: [0; 32], endpoint: None, last_handshake: at, rx: 1, tx: 1, allowed_ips: Vec::new() };
        self.wg.set("nwg2", vec![peer]);
    }

    async fn view(&self) -> Value {
        self.x.call("GET", "/api/diagnostics", None).await.1
    }

    async fn start(&self, body: Value) -> (StatusCode, Value) {
        self.x.call("POST", "/api/diagnostics/run", Some(body)).await
    }

    /// Сбор целиком; ответ — итог.
    async fn run(&self, body: Value) -> Value {
        assert_eq!(self.start(body).await, (StatusCode::ACCEPTED, Value::Null));
        let done = async {
            loop {
                let v = self.view().await;
                if v["state"] == "done" {
                    return v;
                }
                tokio::task::yield_now().await;
            }
        };
        awgm_devkit::within("сбор не кончился", done).await
    }

    /// Проверка `id` группы `n` после сбора: состояние и слово.
    async fn verdict(&self, n: usize, id: &str) -> Value {
        let v = self.run(json!({})).await;
        let of = v["groups"][n]["checks"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("{id}: {v}"));
        json!([of["state"], of["code"]])
    }
}

/// `[id, state, code]` каждой проверки группы.
fn short(group: &Value) -> Value {
    group["checks"].as_array().unwrap().iter().map(|c| json!([c["id"], c["state"], c["code"]])).collect()
}

// Мутации: выход в интернет — по исходному адресу; проверка туннеля не та; рукопожатие — до пробы; группа роутера — и при одном туннеле.
#[tokio::test]
async fn healthy_router_and_tunnel() {
    let d = dx(CLEAN, VIA_WAN).await;
    assert_eq!(d.view().await, json!({ "state": "idle", "startedAt": null, "finishedAt": null, "groups": [] }));
    d.x.call("PUT", "/api/settings/checks", Some(json!({ "url": "http://c.example/up" }))).await;
    let v = d.run(json!({})).await;
    assert!(d.p.runs().iter().any(|(_, s)| s.target == "http://c.example/up" && s.iface == "ppp0"));
    assert!(v["startedAt"].as_u64() <= v["finishedAt"].as_u64() && v["startedAt"].is_u64(), "{v}");
    let [router, tunnel] = &v["groups"].as_array().unwrap()[..] else { panic!("{v}") };
    assert_eq!((&router["tunnel"], &tunnel["tunnel"]), (&Value::Null, &json!({ "id": UP, "name": "tun" })));
    let kmod = json!(["kmod", "ok", "loaded"]);
    // Старт туннеля пишет в роутер, и пауза перед сохранением ещё может идти.
    let save = &router["checks"][3]["code"];
    assert!(save == "saved" || save == "saving", "{router}");
    let want = json!([["wan", "ok", "answers"], ["clock", "ok", "exact"], ["ndms", "ok", "answers"], ["save", "ok", save], kmod, ["routes", "ok", "clean"]]);
    assert_eq!(short(router), want, "{router}");
    assert_eq!(router["checks"][0]["args"], json!({ "wan": "Broadband connection", "ms": 40 }));
    let fine = [["server", "resolved"], ["route", "via"], ["link", "answers"], ["handshake", "fresh"], ["mtu", "same"], ["rpFilter", "open"]];
    let states = short(tunnel);
    assert_eq!(states.as_array().unwrap()[1..], fine.map(|[id, code]| json!([id, "ok", code])), "{tunnel}");
    let one = d.run(json!({ "tunnel": UP })).await;
    assert_eq!((one["groups"].as_array().unwrap().len(), &one["groups"][0]["tunnel"]["id"]), (1, &json!(UP)));
}

// Мутации: каждое условие по отдельности.
#[tokio::test]
async fn faults_are_named() {
    for (routes, get, n, id, want) in [
        ("default dev nwg2 scope link", VIA_WAN, 0, "routes", ["fail", "leak"]),
        (CLEAN, "192.0.2.1 dev nwg2 src 10.8.0.2", 1, "route", ["fail", "loop"]),
        (CLEAN, "", 1, "route", ["skipped", "unread"]),
    ] {
        assert_eq!(dx(routes, get).await.verdict(n, id).await, json!(want), "{routes} / {get}");
    }

    let d = dx(CLEAN, VIA_WAN).await;
    d.handshake(Some(unix_now() - 200));
    assert_eq!(d.verdict(1, "handshake").await, json!(["warn", "old"]));
    d.handshake(None);
    assert_eq!(d.verdict(1, "handshake").await, json!(["fail", "none"]));
    std::fs::write(d.x.w.sysfs.join("nwg2/mtu"), "1280").unwrap();
    assert_eq!(d.verdict(1, "mtu").await, json!(["warn", "differs"]));
    std::fs::write(d.x.w.proc.join("sys/net/ipv4/conf/nwg2/rp_filter"), "1").unwrap();
    assert_eq!(d.verdict(1, "rpFilter").await, json!(["warn", "strict"]));
    d.p.answer(Duration::ZERO, Some(CheckCause::NoLink));
    assert_eq!(d.verdict(1, "link").await, json!(["fail", "noAnswer"]));
    assert_eq!((d.verdict(0, "wan").await, d.verdict(0, "clock").await), (json!(["fail", "noAnswer"]), json!(["skipped", "noAnswer"])));
    d.rec.unrule("route get");
    d.rec.rule("route get", Run::Fail);
    assert_eq!(d.verdict(1, "route").await, json!(["fail", "none"]));

    // Выключенный: сервер, путь и связь не проверяются, маршрут через него — лишний.
    d.x._f.set_iface("Wireguard2", json!({ "description": format!("tun [awgm:{UP}]"), "summary": { "layer": { "conf": "disabled" } } }));
    d.x.w.ndms.ifaces().mark_dirty();
    d.x.call("POST", &format!("/api/tunnels/{UP}/stop"), None).await;
    let v = d.run(json!({})).await;
    assert_eq!(short(&v["groups"][1]), json!([["state", "skipped", "off"]]), "{v}");
    assert_eq!(d.verdict(0, "routes").await, json!(["fail", "stray"]));
}

// Мутации: второй сбор начат; событие без зрителя; неизвестный туннель принят; отчёт прежнего сбора отдаётся
// во время нового.
#[tokio::test]
async fn one_run_at_a_time_and_told_to_viewers() {
    let d = dx(CLEAN, VIA_WAN).await;
    let mut tap = d.x.w.bus.tap();
    d.run(json!({})).await;
    assert!(testutil::streamed(&mut tap, "diagnostics").is_empty());
    let _panel = d.x.w.bus.subscribe(SubKind::Panel);
    d.p.hang();
    assert_eq!(d.start(json!({})).await.0, StatusCode::ACCEPTED);
    let (s, v) = d.start(json!({})).await;
    assert_eq!((s, &v["code"]), (StatusCode::CONFLICT, &json!("conflict")));
    assert_eq!(d.x.call("GET", "/api/diagnostics/report", None).await.0, StatusCode::NOT_FOUND);
    let v = d.view().await;
    assert_eq!((&v["state"], &v["finishedAt"]), (&json!("running"), &Value::Null));
    let first = awgm_devkit::within("события нет", async {
        loop {
            if let Some(v) = testutil::streamed(&mut tap, "diagnostics").pop() {
                return v;
            }
            tokio::task::yield_now().await;
        }
    });
    assert_eq!(first.await["state"], "running");

    let (s, v) = d.start(json!({ "tunnel": "t-zzzzzz" })).await;
    assert_eq!((s, &v["code"]), (StatusCode::NOT_FOUND, &json!("not_found")));
    for bad in [json!({ "client": { "cookie": "x" } }), json!({ "client": { "theme": "x".repeat(600) } })] {
        assert_eq!(d.start(bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
}

// Мутации: псевдонимы не применены или применены к сведениям браузера; ключ туннеля в отчёте; без журнала, проверок или сведений браузера.
#[tokio::test]
async fn report_is_a_file_without_secrets() {
    let mut d = dx(CLEAN, VIA_WAN).await;
    d.x.guests();
    d.x.record_guest().await;
    let id: TunnelId = UP.parse().unwrap();
    d.x.w.store.update(move |c| record::edit(c, &id, serde_json::from_value(json!({ "peer": {
        "publicKey": KEY, "presharedKey": PSK, "endpoint": "203.0.113.5:51820", "allowedIps": ["0.0.0.0/0"] } })).unwrap(), None)).await.unwrap();
    d.rec.rule("addr show", Run::Ok("7: ppp0: <UP>\n    link/ether 50:FF:20:00:11:22\n    inet 203.0.113.9 peer 203.0.113.5/32"));
    d.run(json!({ "client": { "userAgent": "Chrome/148.0.0.0", "viewport": "1280x800" } })).await;
    let r = d.x.app.clone().oneshot(Request::get("/api/diagnostics/report").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(r.headers()["content-disposition"], "attachment");
    let (s, text) = status_text(r).await;
    assert_eq!(s, StatusCode::OK);
    for secret in [KEY, PSK, "203.0.113", "50:FF:20"] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
    let private = d.x.w.store.get().tunnels.get(&UP.parse().unwrap()).unwrap().interface().private_key.clone();
    assert!(!private.is_empty() && !text.contains(&private));
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["network"]["addresses"], json!(["7: ppp0: <UP>", "    link/ether MAC-1", "    inet IP-1 peer SERVER-1/32"]));
    assert_eq!((&v["tunnels"][0]["peer"]["endpoint"], &v["format"], &v["client"]["userAgent"]), (&json!("SERVER-1:51820"), &json!(1), &json!("Chrome/148.0.0.0")));
    assert_eq!(v["checks"].as_array().unwrap().len(), 2);
    assert_eq!(v["moduleTunnels"][0]["id"], super::module_tunnels::DE);
    // Правка туннеля пишет в роутер: сохранение может ещё ждать.
    assert!(v["routerSave"]["state"].is_string(), "{v}");
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["at", "checkLog", "checks", "client", "format", "journal", "moduleTunnels", "modules", "network", "routerSave", "stats", "system", "tunnels", "wan"]);
}
