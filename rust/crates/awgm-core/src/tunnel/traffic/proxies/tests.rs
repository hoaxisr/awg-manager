//! Модули `x-foo` и `x-bar` под надзором, на сокетах отвечает тест; туннель ядра `t-aaaaaa` — на `opkgtun0`.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};

use super::*;
use crate::bus::SubKind;
use crate::module::test_module;
use crate::sys::sampler::Sampler;
use crate::testutil::{FakeNdms, TmpDir, modules_on, serve_module, streamed, warns};
use crate::tunnel::guest::Guests;
use crate::tunnel::link::Link;
use crate::tunnel::record::{self, Backend, TunnelCreate};
use crate::tunnel::tests::kit::set_counters;
use crate::tunnel::traffic::{EVENT, History, Sources, Traffic, get_view};
use crate::tunnel::world::{World, test_record, test_world};

/// Кратно часу.
const T0: u64 = 1_800_000_000;
const A: &str = "t-aaaaaa";
const FOO: &str = "x-foo";
const BAR: &str = "x-bar";

type Answer = Arc<Mutex<(u16, String)>>;

struct Px {
    _f: FakeNdms,
    _d: TmpDir,
    w: World,
    m: Modules,
    s: Sources,
    history: watch::Sender<History>,
    traffic: Traffic,
    foo: Answer,
    bar: Answer,
}

fn line(id: &str, rx: u64, uplink: Value) -> Value {
    let mut l = json!({"id": id, "name": format!("Прокси {id}"), "rx": rx, "tx": rx / 10});
    if !uplink.is_null() {
        l["uplink"] = uplink;
    }
    l
}

fn lines(module: &str, lines: Value) -> (u16, String) {
    (200, json!({"href": format!("/x/{module}/p"), "lines": lines}).to_string())
}

fn sum(v: &Value, key: &str) -> u64 {
    v["tunnels"][key]["rx"].as_array().unwrap_or_else(|| panic!("нет ряда {key}: {v}")).iter().map(|n| n.as_u64().unwrap()).sum()
}

impl Px {
    async fn new() -> Px {
        let (f, d) = (FakeNdms::start(awgm_devkit::KN1810).await, TmpDir::new("proxies"));
        let (w, ..) = test_world(&f, &d).await;
        let link = Link::from_system(Backend::Kernel, "OpkgTun0".into(), "opkgtun0".into());
        test_record(&w, A, TunnelCreate { enabled: true, ..record::sample("k") }, Some(link)).await;
        set_counters(&w.sysfs, "opkgtun0", 0, 0);
        let declared = |n: &str| {
            let mut i = test_module(&d, n, "exec sleep 1000");
            let manifest = Arc::make_mut(&mut i.manifest);
            (manifest.contract, manifest.traffic) = (Some(awgm_proto::CONTRACT), true);
            i
        };
        let m = modules_on(w.bus.clone(), &d, vec![declared(FOO), declared(BAR)]);
        let [foo, bar] = [FOO, BAR].map(|n| Answer::new(Mutex::new(lines(n, json!([])))));
        let s = Sources { w: w.clone(), guests: Guests::new(w.clone(), m.clone()), proxies: Proxies::new(m.clone()) };
        let mut tx = None;
        let traffic = Sampler::spawn(|history| {
            tx = Some(history);
            async {}
        });
        let x = Px { _f: f, _d: d, w, m, s, history: tx.unwrap(), traffic, foo, bar };
        for (n, a) in [(FOO, &x.foo), (BAR, &x.bar)] {
            x.m.ready(&n.parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
            let a = a.clone();
            serve_module(&x.m, n, Router::new().route(TRAFFIC_PATH, axum::routing::get(move || async move {
                let (status, body) = a.lock().unwrap().clone();
                (StatusCode::from_u16(status).unwrap(), body)
            })));
        }
        warns();
        x
    }

    /// Чтение в `T0 + at`; тело `GET /api/traffic` после него.
    async fn take(&mut self, at: u64) -> Value {
        self.s.take(T0 + at, self.w.bus.viewers(), &self.history).await;
        let r = get_view(State(self.traffic.clone()), "/api/traffic".parse().unwrap()).await.ok().unwrap();
        serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap()
    }
}

// Мутации: ряд без имени модуля; `proxies` не в событии; список — прошлого чтения; отказ одного модуля гасит другой.
#[tokio::test]
async fn proxies_lie_beside_tunnels_in_answer_and_stream() {
    let mut x = Px::new().await;
    let _panel = x.w.bus.subscribe(SubKind::Panel).unwrap();
    let mut tap = x.w.bus.tap();
    *x.foo.lock().unwrap() = lines(FOO, json!([line("nl", 500, Value::Null), line("TV", 0, json!({"device": "opkgtun0"}))]));
    *x.bar.lock().unwrap() = (500, "нет".into());
    x.take(0).await;
    *x.foo.lock().unwrap() = lines(FOO, json!([line("nl", 1500, Value::Null), line("TV", 700, json!({"device": "opkgtun0"}))]));
    set_counters(&x.w.sysfs, "opkgtun0", 900, 0);
    let v = x.take(10).await;
    assert_eq!((sum(&v, "x-foo:nl"), sum(&v, "x-foo:TV"), sum(&v, A)), (1000, 700, 900));
    assert_eq!((&v["tunnels"]["x-foo:nl"]["rxTotal"], &v["tunnels"]["x-foo:nl"]["txTotal"]), (&json!(1500), &json!(150)));
    let proxies = json!([
        {"id": "x-foo:nl", "name": "Прокси nl", "href": "/x/x-foo/p"},
        {"id": "x-foo:TV", "name": "Прокси TV", "href": "/x/x-foo/p", "through": A},
    ]);
    assert_eq!(v["proxies"], proxies);
    let [e] = &streamed(&mut tap, EVENT)[..] else { panic!("событий не одно") };
    assert_eq!((&e["proxies"], &e["tunnels"]["x-foo:nl"]["rx"]), (&proxies, &json!([1000])));
    x.m.shutdown().await;
}

// Мутации: неответивший забыт; его строки — с прежними числами, а не стоят; негодный ответ принят; отказ пишется каждый
// раз; после успеха та же причина молчит; удалённый остаётся; пропавшая строка остаётся; невыключенный модуль без поля.
#[tokio::test]
async fn silence_keeps_history_and_removal_drops_it() {
    let mut x = Px::new().await;
    let ids = |v: &Value| v["proxies"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let foo = |x: &Px, rx: u64| *x.foo.lock().unwrap() = lines(FOO, json!([line("nl", rx, Value::Null), line("b", 0, Value::Null)]));
    *x.bar.lock().unwrap() = lines(BAR, json!([line("nl", 7, Value::Null)]));
    foo(&x, 0);
    x.take(0).await;
    foo(&x, 1000);
    x.take(10).await;
    for (n, (at, bad)) in [(20, (409, "занято")), (30, (409, "занято")), (40, (200, "{}")), (50, (200, r#"{"href":"/","lines":[]}"#))].into_iter().enumerate() {
        *x.foo.lock().unwrap() = (bad.0, bad.1.into());
        set_counters(&x.w.sysfs, "opkgtun0", at, 0);
        let v = x.take(at).await;
        assert_eq!((sum(&v, "x-foo:nl"), &v["tunnels"]["x-foo:nl"]["rxTotal"]), (1000, &json!(1000)));
        assert_eq!((sum(&v, A), ids(&v)), (at, vec!["x-bar:nl".into(), "x-foo:nl".into(), "x-foo:b".into()]));
        let said = warns();
        assert_eq!(said.len(), usize::from(n != 1), "{said:?}");
        assert!(said.iter().all(|w| w.contains("компонент x-foo: трафик прокси не принят")), "{said:?}");
    }
    // Стоял: за сколько набралось, неизвестно.
    foo(&x, 5000);
    assert_eq!(sum(&x.take(60).await, "x-foo:nl"), 1000);
    foo(&x, 5100);
    assert_eq!(sum(&x.take(70).await, "x-foo:nl"), 1100);
    *x.foo.lock().unwrap() = (200, r#"{"href":"/","lines":[]}"#.into());
    x.take(80).await;
    assert_eq!(warns().len(), 1, "после успеха причина — новая");

    x.m.stop(FOO).await.unwrap();
    let v = x.take(90).await;
    assert_eq!((sum(&v, "x-foo:nl"), ids(&v).len(), warns()), (1100, 3, vec![]));
    x.m.claim(FOO).await.unwrap().retire().await.unwrap();
    let v = x.take(100).await;
    assert_eq!((v["tunnels"].get("x-foo:nl"), ids(&v)), (None, vec!["x-bar:nl".into()]));
    *x.bar.lock().unwrap() = lines(BAR, json!([line("de", 1, Value::Null)]));
    let v = x.take(110).await;
    assert_eq!((v["tunnels"].get("x-bar:nl"), ids(&v)), (None, vec!["x-bar:de".into()]));
    x.m.shutdown().await;
}

// Мутация: спрашивать по очереди → первый, ждущий второго, не ответил бы за срок.
#[tokio::test]
async fn modules_are_asked_at_once() {
    let d = TmpDir::new("atonce");
    let mods = ["aa", "bb"].map(|n| {
        let mut i = test_module(&d, n, "exec sleep 1000");
        Arc::make_mut(&mut i.manifest).traffic = true;
        i
    });
    let m = crate::testutil::modules_up(&d, mods.into());
    let bells = [Arc::new(Notify::new()), Arc::new(Notify::new())];
    for (i, n) in ["aa", "bb"].into_iter().enumerate() {
        m.ready(&n.parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        let (mine, other) = (bells[i].clone(), bells[1 - i].clone());
        serve_module(&m, n, Router::new().route(TRAFFIC_PATH, axum::routing::get(move || async move {
            other.notify_one();
            mine.notified().await;
            json!({"href": "/p", "lines": [{"id": "a", "name": "A", "rx": 1, "tx": 2}]}).to_string()
        })));
    }
    let read = Proxies::new(m.clone()).read().await;
    let got: Vec<_> = read.iter().map(|(k, b)| (k.to_string(), *b)).collect();
    assert_eq!(got, [("aa:a".to_owned(), Some([1, 2])), ("bb:a".to_owned(), Some([1, 2]))]);
    m.shutdown().await;
}

// Мутации: у «а» — туннель, конец цепочки; устройство не ищется; неизвестное устройство даёт саму строку.
#[test]
fn through_is_the_immediate_host() {
    let mut p = Proxies::new(Modules::fixed(Vec::new()));
    let all = json!({"href": "/x/x-foo/p", "lines": [
        line("a", 0, json!({"line": "b"})), line("b", 0, json!({"device": "opkgtun0"})),
        line("c", 0, json!({"device": "eth3"})), line("d", 0, Value::Null),
    ]});
    p.seen.insert(FOO.parse().unwrap(), serde_json::from_value(all).unwrap());
    let devices = BTreeMap::from([("opkgtun0".to_owned(), Key::Tunnel(A.parse().unwrap()))]);
    let got: Vec<_> = p.list(&devices).into_iter().map(|p| p.through.map(|k| k.to_string())).collect();
    assert_eq!(got, [Some("x-foo:b"), Some(A), None, None].map(|w| w.map(str::to_owned)));
}
