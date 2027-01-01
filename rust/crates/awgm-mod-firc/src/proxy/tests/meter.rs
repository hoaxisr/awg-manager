//! Трафик прокси (B44): счёт по ответам `/tunnels/state` и ответ ядру.

use super::*;
use awgm_devkit::within;
use awgm_proto::manifest::{Manifest, stamp};
use awgm_proto::proxy_traffic::ProxyTraffic;
use std::time::Duration;
use tokio::time::{Instant, advance};

const STATE: &str = "/api/m/firc/v1/tunnels/state";

fn rates(of: &[(&str, u64, u64)]) -> Vec<u8> {
    let one = |(id, rx, tx): &(&str, u64, u64)| json!({"id": id, "device": "tunvless0", "nodes": [], "rxBps": rx, "txBps": tx});
    json!({"tunnels": of.iter().map(one).collect::<Vec<_>>()}).to_string().into_bytes()
}

/// Учтено по каждому прокси.
async fn totals(m: &Meter) -> Vec<(String, u64, u64)> {
    m.turn().await.totals()
}

fn is(id: &str, rx: u64, tx: u64) -> (String, u64, u64) {
    (id.to_owned(), rx, tx)
}

// Мутации: первый ответ даёт объём; время — от первого ответа; секунды вместо мс; rx и tx перепутаны; пропавший остаётся;
// негодное тело забывает всех или сдвигает время.
#[tokio::test]
async fn meter_counts_rate_over_time_between_answers() {
    let (m, t0) = (Meter::default(), Instant::now());
    let saw = async |ms: u64, body: &[u8]| m.turn().await.saw(t0 + Duration::from_millis(ms), body);
    assert!(saw(0, &rates(&[("a", 777, 777), ("B_1", 5, 5)])).await);
    assert_eq!(totals(&m).await, [is("B_1", 0, 0), is("a", 0, 0)]);
    saw(10_000, &rates(&[("a", 1000, 10), ("B_1", 0, 0)])).await;
    saw(15_000, &rates(&[("a", 1000, 10), ("B_1", 0, 0)])).await;
    assert_eq!(totals(&m).await, [is("B_1", 0, 0), is("a", 15_000, 150)]);
    // Скорость 0 у перезапущенного `fircd`: прибавить нечего. Дальше — доли секунды.
    saw(20_000, &rates(&[("a", 0, 0)])).await;
    assert_eq!(totals(&m).await, [is("a", 15_000, 150)]);
    for bad in [&b"<html>"[..], b"{}", br#"{"tunnels":[{"id":"a","rxBps":-1,"txBps":0}]}"#] {
        assert!(!saw(20_100, bad).await);
    }
    saw(20_250, &rates(&[("a", 1000, 0), ("B_1", 1000, 0)])).await;
    assert_eq!(totals(&m).await, [is("B_1", 0, 0), is("a", 15_250, 150)]);
}

/// `fircd`, у которого скорость — за время с прошлого ответа, как в `rate_of_key`.
struct Daemon {
    /// Прошло через прокси `nl`.
    bytes: u64,
    last: Option<(Instant, u64)>,
}

impl Daemon {
    fn state(&mut self) -> Vec<u8> {
        let now = Instant::now();
        let rate = self.last.map_or(0, |(at, was)| (self.bytes - was) * 1000 / (now - at).as_millis() as u64);
        self.last = Some((now, self.bytes));
        rates(&[("nl", rate, 0)])
    }
}

fn config() -> Value {
    json!({"tunnels": [{"id": "nl", "device": "tunvless0", "description": "", "uplink": {"kind": "auto", "ref": ""}, "sources": []}]})
}

// Мутации: ответ странице не учтён; учтён дважды; отказ `fircd` стирает счёт или даёт прежние числа вместо отказа.
#[tokio::test(start_paused = true)]
async fn answers_to_the_panel_are_counted_once() {
    let d = Arc::new(Mutex::new(Daemon { bytes: 1 << 40, last: None }));
    let broken = Arc::new(Mutex::new(None::<(u16, &str)>));
    let (daemon, fault) = (d.clone(), broken.clone());
    let x = fx("meter", move |r| match (r.uri().path(), *fault.lock().unwrap()) {
        ("/api/v1/tunnels/state", Some((status, body))) => Response::builder().status(status).body(Body::from(body)).unwrap(),
        ("/api/v1/tunnels/state", None) => Response::new(Body::from(daemon.lock().unwrap().state())),
        _ => axum::Json(config()).into_response(),
    })
    .await;
    let p = Proxy::new(x.sock.clone());
    let flow = async |secs: u64, bytes: u64| {
        advance(Duration::from_secs(secs)).await;
        d.lock().unwrap().bytes += bytes;
    };
    let core = async || p.traffic().await.map(|t| t.lines[0].rx).map_err(|r| r.status().as_u16());
    assert_eq!(core().await, Ok(0));
    flow(10, 10_000).await;
    let page = p.handle(request("GET", STATE, &[], ""), &x.core).await;
    assert_eq!(page.status(), StatusCode::OK);
    flow(5, 50_000).await;
    assert_eq!(core().await, Ok(60_000));
    for (status, body, want) in [(500, "{}", 500), (200, "<html>", 502)] {
        *broken.lock().unwrap() = Some((status, body));
        assert_eq!(core().await, Err(want));
    }
    *broken.lock().unwrap() = None;
    flow(10, 1_000).await;
    assert_eq!(core().await, Ok(61_000));
}

// Мутации: ответ собирается заново из разобранного; прочие ответы читаются целиком.
#[tokio::test]
async fn state_reaches_the_client_byte_for_byte_and_the_rest_streams() {
    const BODY: &str = "{ \"tunnels\" : [ {\"id\":\"nl\",\"rxBps\":1,\"txBps\":2,\"why\":\"\\u044f\"} ],  \"new\":1.50 }\n";
    let (tx, rx) = mpsc::channel(1);
    let endless = Mutex::new(Some(rx));
    let x = fx("bytes", move |r| match r.uri().path() {
        "/api/v1/tunnels/state" => Response::builder().header("content-type", "application/json").header("x-daemon", "yes").body(Body::from(BODY)).unwrap(),
        _ => Response::new(Body::from_stream(ChannelStream { rx: endless.lock().unwrap().take().unwrap() })),
    })
    .await;
    let p = Proxy::new(x.sock.clone());
    let (status, headers, body) = read_all(p.handle(request("GET", STATE, &[], ""), &x.core).await).await;
    assert_eq!((status, &body[..]), (StatusCode::OK, BODY.as_bytes()));
    assert_eq!((&headers["x-daemon"], &headers["content-type"], &headers["content-length"]), (&"yes".parse().unwrap(), &"application/json".parse().unwrap(), &BODY.len().to_string().parse().unwrap()));
    assert_eq!(totals(&p.meter).await, [is("nl", 0, 0)]);

    tx.send(Ok(Bytes::from_static(b"part"))).await.unwrap();
    let list = p.handle(request("GET", "/api/m/firc/v1/tunnels", &[], ""), &x.core);
    let mut body = within("ответ, который не кончился", list).await.into_body();
    assert_eq!(body.frame().await.unwrap().unwrap().into_data().unwrap(), "part");
}

// Мутация: запрос страницы не ждёт очереди → ответы учлись бы не в том порядке, в каком их считал `fircd`.
#[tokio::test]
async fn state_is_asked_one_at_a_time() {
    let x = fx("turn", |r| Response::new(Body::from(if r.uri().path().ends_with("/state") { rates(&[]) } else { br#"{"groups":[]}"#.to_vec() }))).await;
    let p = Proxy::new(x.sock.clone());
    let paths = || x.hits.lock().unwrap().iter().map(|h| h.path.clone()).collect::<Vec<_>>();
    let turn = p.meter.turn().await;
    let mut page = std::pin::pin!(p.handle(request("GET", STATE, &[], ""), &x.core));
    tokio::select! {
        biased;
        _ = &mut page => panic!("не дождался очереди"),
        // Прочие запросы очереди не ждут.
        g = p.groups() => assert!(g.is_ok()),
    }
    assert_eq!(paths(), ["/api/v1/groups"]);
    drop(turn);
    assert_eq!(page.await.status(), StatusCode::OK);
    assert_eq!(paths(), ["/api/v1/groups", "/api/v1/tunnels/state"]);
}

// Мутации: имя — как есть; пустое — сразу устройство; узел с учётными данными или обычным портом; `tunnel` и `iface` перепутаны; ссылка на строку, которой нет, осталась;
// поле с источниками в типе.
#[tokio::test]
async fn core_gets_names_and_uplinks() {
    let one = |id: &str, description: &str, uplink: Value| {
        json!({"id": id, "device": format!("tun-{id}"), "description": description, "enable": true, "uplink": uplink, "sources": [{"id": "s", "kind": "link", "link": "vless://SECRET"}]})
    };
    let auto = json!({"kind": "auto", "ref": ""});
    let sub = |id: &str, url: &str| {
        let mut t = one(id, "", json!({"kind": "auto", "ref": ""}));
        t["sources"].as_array_mut().unwrap().push(json!({"id": "s2", "kind": "subscription", "name": "", "url": url}));
        t
    };
    let list = json!({"tunnels": [
        one("nl", "Нидерланды", auto.clone()),
        one("TV_1", "Кино \u{1F468}\u{200D}\u{1F469}", json!({"kind": "iface", "ref": "nwg0"})),
        one("b", "", json!({"kind": "tunnel", "ref": "TV_1"})),
        one("c", " ", json!({"kind": "tunnel", "ref": "gone"})),
        sub("d", "https://u:SECRET@sub.example:8443/SECRET?k=SECRET"),
        sub("e", "https://sub.example:443/SECRET#SECRET"),
        // Удалён между двумя вопросами: в состоянии его уже нет.
        one("gone", "Ушёл", auto),
    ]});
    let x = fx("names", move |r| {
        let state = rates(&[("nl", 0, 0), ("TV_1", 0, 0), ("b", 0, 0), ("c", 0, 0), ("d", 0, 0), ("e", 0, 0), ("new", 0, 0)]);
        Response::new(Body::from(if r.uri().path().ends_with("/state") { state } else { list.to_string().into_bytes() }))
    })
    .await;
    let got = serde_json::to_value(Proxy::new(x.sock.clone()).traffic().await.unwrap_or_else(|_| panic!("отказ"))).unwrap();
    assert_eq!(got, json!({"href": "/engine/firc/proxy", "lines": [
        {"id": "nl", "name": "Нидерланды", "rx": 0, "tx": 0},
        {"id": "TV_1", "name": "Кино \u{1F468}\u{1F469}", "rx": 0, "tx": 0, "uplink": {"device": "nwg0"}},
        {"id": "b", "name": "tun-b", "rx": 0, "tx": 0, "uplink": {"line": "TV_1"}},
        {"id": "c", "name": "tun-c", "rx": 0, "tx": 0},
        {"id": "d", "name": "sub.example:8443", "rx": 0, "tx": 0},
        {"id": "e", "name": "sub.example", "rx": 0, "tx": 0},
    ]}));
    let manifest = Manifest::parse(&stamp(include_bytes!("../../../manifest.json"), awgm_proto::VERSION).unwrap()).unwrap();
    ProxyTraffic::parse(got.to_string().as_bytes(), &manifest).unwrap();
}
