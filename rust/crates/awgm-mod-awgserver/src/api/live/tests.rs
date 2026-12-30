//! Связь и трафик клиентов: когда читается netlink и что из этого выходит (B29, B30).

use std::sync::Arc;

use awgm_devkit::rig::Running;
use awgm_devkit::soon;
use awgm_net::wgnl::PeerStat;
use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::{HEADER_CORE_VERSION, VERSION, exit, keys};
use futures_util::stream::{self, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use super::*;
use crate::data;
use crate::fixtures::{ours, owned, server};
use crate::live::Live;
use crate::testrig::Keenetic;

const ONE: &str = "/api/m/awgserver/servers/s-0a1b2c3d";
const PEER: &str = "/api/m/awgserver/servers/s-0a1b2c3d/peers/p-1";

fn stat(rx: u64, tx: u64, handshake: u64) -> PeerStat {
    PeerStat { public_key: [7; 32], endpoint: "203.0.113.14:5000".parse().ok(), last_handshake: Some(handshake), rx, tx, allowed_ips: vec![] }
}

/// Стенд с одним сервером, ключ клиента — настоящий.
async fn stand(name: &str) -> Keenetic {
    let mut record = server();
    record["peers"][0]["publicKey"] = json!(keys::base64(&[7; 32]));
    let h = Keenetic::new(name, vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    h.stand().peers.insert("Wireguard2".into(), vec![keys::base64(&[7; 32])]);
    h.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}))
}

fn live(h: &Keenetic, rx: u64, tx: u64) {
    h.wg.set("nwg3", vec![stat(rx, tx, unix_now())]);
}

async fn peer(h: &Keenetic) -> Value {
    h.rig.call("GET", ONE, "").await.1["peers"][0].clone()
}

async fn total(h: &Keenetic) -> (Value, Value) {
    let p = peer(h).await;
    (p["rx"].clone(), p["tx"].clone())
}

/// Команда роутеру обнуляет живой счётчик, как у погашенного интерфейса.
fn writes_zero_the_counters(h: &Keenetic) {
    let wg = h.wg.clone();
    h.rig.fake.on("POST", "/ndms/", move |_| wg.set("nwg3", vec![stat(0, 0, 0)]));
}

async fn done(m: Running) {
    assert_eq!(m.stop().await, exit::OK);
}

// B29: без запроса чтений нет; тик — одно чтение, «на связи» считается от его времени; отказ netlink события не
// даёт и учёт не меняет; удалённый сервер и остановка кончают поток. Мутации: чтение до тика; возраст
// рукопожатия от часов, а не от тика; событие на отказе; поток переживает сервер или модуль: красный.
#[tokio::test]
async fn live_b29_a_read_per_tick_and_none_without_one() {
    let h = stand("feed").await;
    let env = Env::read(|k| h.rig.env.get(k).cloned()).unwrap();
    let store = awgm_store::load(h.rig.data(), data::SCHEMA, |_| {}).ok().unwrap();
    let (alive, down) = watch::channel(());
    let core = Core::from_env(&env, "awgserver".parse().unwrap());
    let st = St::new(core, store, Arc::default(), Live::new(h.wg.clone()), down);
    let id: OwnId = "s-0a1b2c3d".parse().unwrap();
    let open = || {
        let (tx, rx) = mpsc::unbounded_channel::<u64>();
        let ticks = stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|now| (now, rx)) });
        (tx, Box::pin(feed(st.clone(), id.clone(), Box::pin(ticks))))
    };
    h.wg.set("nwg3", vec![stat(10, 20, 1000)]);
    let (tick, mut events) = open();
    assert_eq!(h.wg.reads(), 0);
    let mut next = async |now| {
        tick.send(now).unwrap();
        soon(events.next()).await.map(|e| serde_json::to_value(e).unwrap())
    };
    let want = |online| {
        json!({"server": "s-0a1b2c3d", "peers": [{"id": "p-1", "online": online, "handshake": 1000,
               "endpoint": "203.0.113.14:5000", "rx": 10, "tx": 20}]})
    };
    assert_eq!(next(1179).await, Some(want(true)));
    assert_eq!(next(1180).await, Some(want(false)));
    assert_eq!(h.wg.reads(), 2);

    // Отказ: тик без события; следующий — с прежним итогом.
    h.wg.broken(true);
    tick.send(1181).unwrap();
    tokio::select! {
        event = events.next() => panic!("событие на отказе: {}", serde_json::to_value(event.map(|e| e.peers.len())).unwrap()),
        () = async { while h.wg.reads() < 3 { tokio::task::yield_now().await } } => {}
    }
    h.wg.broken(false);
    tick.send(1182).unwrap();
    assert_eq!(soon(events.next()).await.map(|e| serde_json::to_value(e).unwrap()), Some(want(false)));

    st.store
        .update(|d| {
            d.servers.clear();
            Ok::<_, std::convert::Infallible>(())
        })
        .await
        .ok()
        .unwrap();
    tick.send(1183).unwrap();
    assert!(soon(events.next()).await.is_none(), "сервера нет");

    let (_tick, mut events) = open();
    drop(alive);
    assert!(soon(events.next()).await.is_none(), "модуль останавливается");
}

// B29, B44: netlink читается только по подписке на сервер; открытый поток не держит остановку модуля.
// Мутации: чтение при старте; отправитель остановки не отпускается: красный.
#[tokio::test]
async fn live_b44_a_subscription_reads_and_does_not_hold_the_stop() {
    let h = stand("sse").await;
    live(&h, 10, 20);
    let m = h.started().await;
    assert_eq!(h.wg.reads(), 0);
    let mut socket = UnixStream::connect(h.rig.sock()).await.unwrap();
    let request = format!("GET {ONE}/live HTTP/1.1\r\nhost: x\r\n{HEADER_CORE_VERSION}: {VERSION}\r\n\r\n");
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut got = String::new();
    while !got.contains("\"rx\":10,\"tx\":20}]}\n\n") {
        let mut chunk = [0; 1024];
        let n = soon(socket.read(&mut chunk)).await.unwrap();
        assert!(n > 0, "поток оборван: {got}");
        got.push_str(std::str::from_utf8(&chunk[..n]).unwrap());
    }
    assert!(got.contains("text/event-stream") && got.contains("event: awgserver.peers\n"), "{got}");
    assert_eq!(h.wg.reads(), 1);
    assert_eq!(h.rig.call("GET", "/api/m/awgserver/servers/s-ffffffff/live", "").await.0, 404);
    done(m).await;
}

// B30: чтение — до команды, обнуляющей счётчик: трафик, которого никто не видел, не теряется. Мутации: чтение
// после команды или без него — у клиента и у сервера: красный.
#[tokio::test]
async fn live_b30_reads_before_the_command_that_zeroes() {
    for (name, method, path, body) in [("off", "PUT", PEER, r#"{"enabled":false}"#), ("stop", "POST", "/api/m/awgserver/servers/s-0a1b2c3d/stop", "")] {
        let h = stand(name).await;
        writes_zero_the_counters(&h);
        live(&h, 100, 200);
        let m = h.started().await;
        assert_eq!(total(&h).await, (json!(100), json!(200)), "{name}");
        live(&h, 150, 260);
        let (status, answer) = h.rig.call(method, path, body).await;
        assert_eq!(status, 204, "{name}: {answer}");
        assert_eq!(total(&h).await, (json!(150), json!(260)), "{name}");
        live(&h, 5, 5);
        assert_eq!(total(&h).await, (json!(155), json!(265)), "{name}");
        done(m).await;
    }
}

// B25, B30, B44: «на связи» в списке и итог в карточке; сброс; сбой чтения — без полей и без изменения итога;
// удалённый клиент уходит вместе с итогом. Мутации: ручка сброса не сбрасывает; `online` у выключенного; ноль
// вместо отсутствия на отказе: красный.
#[tokio::test]
async fn live_b30_list_card_and_reset() {
    let h = stand("card").await;
    let m = h.started().await;
    let online = async || h.rig.call("GET", "/api/m/awgserver/servers", "").await.1[0]["online"].clone();
    // Интерфейса нет или он погашен — это не отказ чтения.
    assert_eq!((online().await, total(&h).await), (json!(0), (json!(0), json!(0))));
    live(&h, 100, 200);
    assert_eq!(online().await, json!(1));
    let p = peer(&h).await;
    assert_eq!((&p["online"], &p["rx"], &p["endpoint"]), (&json!(true), &json!(100), &json!("203.0.113.14:5000")));

    let reset = async |pid: &str| h.rig.call("POST", &format!("{ONE}/peers/{pid}/traffic/reset"), "").await.0;
    live(&h, 130, 210);
    assert_eq!(reset("p-9").await, 404);
    assert_eq!(reset("p-1").await, 204);
    // Увиденное при сбросе: 130/210.
    assert_eq!(total(&h).await, (json!(0), json!(0)));
    live(&h, 137, 211);
    assert_eq!(total(&h).await, (json!(7), json!(1)));

    h.wg.broken(true);
    assert_eq!(online().await, Value::Null);
    assert_eq!(total(&h).await, (Value::Null, Value::Null));
    h.wg.broken(false);
    assert_eq!(total(&h).await, (json!(7), json!(1)));

    // Пира на интерфейсе нет: на связи никого, итог на месте.
    h.wg.set("nwg3", vec![]);
    assert_eq!((online().await, total(&h).await), (json!(0), (json!(7), json!(1))));

    live(&h, 137, 211);
    assert_eq!(h.rig.call("PUT", PEER, r#"{"enabled":false}"#).await.0, 204);
    assert_eq!(online().await, json!(0), "выключенный не на связи");
    assert_eq!(h.rig.call("DELETE", PEER, "").await.0, 204);
    assert_eq!(h.rig.call("GET", ONE, "").await.1["peers"], json!([]));
    assert_eq!(online().await, json!(0));
    done(m).await;
}
