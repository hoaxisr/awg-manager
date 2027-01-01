use awgm_devkit::rig::Running;
use awgm_net::wgnl::PeerStat;
use awgm_proto::exit;
use awgm_proto::testkit::assert_card;
use serde_json::{Value, json};

use crate::fixtures::{ours, owned, server};
use awgm_proto::clock::unix_now;
use awgm_proto::keys;
use crate::testrig::{Keenetic, SERVER, settings};

const CARD: &str = "/api/m/awgserver/card";
const LIVE: &str = "/api/m/awgserver/servers/s-0a1b2c3d";

async fn card(h: &Keenetic) -> Value {
    let (status, card) = h.rig.call("GET", CARD, "").await;
    assert_eq!(status, 200);
    assert_card(&card, &["SERVER-PRIVATE", "PEER-PRIVATE", "PEER-PSK", "10.8.0.2", "Ноутбук"]);
    card
}

fn row(name: &str, ru: &str, en: &str, tone: &str, id: &str) -> Value {
    json!({"label": name, "value": {"ru": ru, "en": en}, "tone": tone, "href": format!("/servers/wireguard/{id}")})
}

/// Карточные события.
fn published(h: &Keenetic) -> usize {
    h.rig.events().iter().filter(|e| e["resource"] == "awgserver.card").count()
}

/// Сервер с клиентом, у которого настоящий ключ.
async fn one(name: &str) -> (Keenetic, Running) {
    let mut record = server();
    record["peers"][0]["publicKey"] = json!(keys::base64(&[7; 32]));
    // Второй клиент на связь не выходил.
    let mut silent = record["peers"][0].clone();
    (silent["id"], silent["publicKey"], silent["address"]) = (json!("p-2"), json!("SILENT-PUBLIC"), json!("10.8.0.3"));
    record["peers"].as_array_mut().unwrap().push(silent);
    let h = Keenetic::new(name, vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let h = h.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.started().await;
    (h, m)
}

fn online(h: &Keenetic) {
    let stat = PeerStat { public_key: [7; 32], endpoint: None, last_handshake: Some(unix_now()), rx: 1, tx: 1, allowed_ips: vec![] };
    h.wg.set("nwg3", vec![stat]);
}

// B36: серверов больше четырёх — три строки и «ещё N» со ссылкой на список. Мутации: строк пять; без ссылки у
// «ещё»; показаны не первые три: красный.
#[tokio::test]
async fn card_b36_five_servers_are_three_and_a_rest() {
    let mut all = Vec::new();
    let mut links = serde_json::Map::new();
    for n in 1..=5u16 {
        let mut s = server();
        s["id"] = json!(format!("s-0000000{n}"));
        s["name"] = json!(format!("Сервер {n}"));
        s["port"] = json!(51820 + n);
        s["address"] = json!(format!("10.{n}.0.1"));
        all.push(s);
        links.insert(format!("s-0000000{n}"), owned(&format!("Wireguard{n}"), &format!("nwg{n}")));
    }
    let h = Keenetic::new("five", vec![ours("Wireguard1", "Сервер 1", "s-00000001", "10.1.0.1")]).await;
    let h = h.with(json!(all), Value::Object(links));
    let m = h.started().await;
    let missing = |n: u8| row(&format!("Сервер {n}"), "Нет на роутере", "Not on the router", "err", &format!("s-0000000{n}"));
    let rest = json!({"label": {"ru": "Ещё", "en": "More"}, "value": "2", "href": "/servers/wireguard"});
    assert_eq!(card(&h).await["rows"], json!([row("Сервер 1", "Работает", "Running", "ok", "s-00000001"), missing(2), missing(3), rest]));
    assert_eq!(m.stop().await, exit::OK);
}

// B36: состояния и «на связи» из последнего чтения; сама карточка клиентов не читает. Мутации: карточка зовёт
// `live::read`; чтений не было, а число есть; тон или слова другого состояния; число не из чтения: красный.
#[tokio::test]
async fn card_b36_online_comes_from_the_last_reading() {
    let (h, m) = one("online").await;
    let plain = row("Дом", "Работает", "Running", "ok", "s-0a1b2c3d");
    // Чтение, на котором интерфейса нет, — не «0 из 2».
    h.rig.call("GET", LIVE, "").await;
    assert_eq!(card(&h).await["rows"], json!([plain.clone()]));
    online(&h);
    assert_eq!(card(&h).await["rows"], json!([plain]));
    assert_eq!(h.wg.reads(), 1);
    h.rig.call("GET", LIVE, "").await;
    assert_eq!(card(&h).await["rows"], json!([row("Дом", "Работает · на связи 1 из 2", "Running · 1 of 2 online", "ok", "s-0a1b2c3d")]));
    assert_eq!(h.wg.reads(), 2);
    h.stand().ifaces[0].conf = "disabled".into();
    assert_eq!(card(&h).await["rows"], json!([row("Дом", "Выключен", "Off", "off", "s-0a1b2c3d")]));
    h.stand().ifaces.clear();
    assert_eq!(card(&h).await["rows"], json!([row("Дом", "Нет на роутере", "Not on the router", "err", "s-0a1b2c3d")]));
    h.answer_instead("GET", "/ndms/interfaces", 503, json!({"code": "unavailable", "message": "молчит"}));
    assert_eq!(card(&h).await["rows"], json!([row("Дом", "Состояние неизвестно", "State unknown", "off", "s-0a1b2c3d")]));
    assert_eq!(m.stop().await, exit::OK);
}

// B36: «не совпадает с записью». Мутация: отметка не смотрится → красный.
#[tokio::test]
async fn card_b36_mismatch() {
    let h = Keenetic::new("differs", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let h = h.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let mut file: Value = serde_json::from_slice(&std::fs::read(h.rig.data()).unwrap()).unwrap();
    file["mismatched"] = json!({"s-0a1b2c3d": {"made": false, "nat": true, "policy": false, "peers": []}});
    std::fs::write(h.rig.data(), file.to_string()).unwrap();
    let m = h.started().await;
    let want = row("Дом", "Не совпадает с записью", "Differs from the record", "warn", "s-0a1b2c3d");
    assert_eq!(card(&h).await["rows"], json!([want]));
    assert_eq!(m.stop().await, exit::OK);
}

// B36: серверов нет — одна строка, роутер не спрашивается. Мутации: строк нет; список читается: красный.
#[tokio::test]
async fn card_b36_no_servers() {
    let h = Keenetic::new("empty", Vec::new()).await;
    let m = h.started().await;
    let asked = h.rig.count("GET /ndms/interfaces");
    let want = json!({"rows": [{"label": {"ru": "Сервер не создан", "en": "No server yet"}, "value": "—", "href": "/servers/wireguard"}]});
    assert_eq!(card(&h).await, want);
    assert_eq!(h.rig.count("GET /ndms/interfaces"), asked);
    assert_eq!(m.stop().await, exit::OK);
}

// B36: инвалидация — только когда строка изменилась и карточку спрашивали. Мутации: публикуется всегда; не
// публикуется; без спроса; чтение клиентов карточку не трогает: красный.
#[tokio::test]
async fn card_b36_published_only_when_a_row_changes() {
    let (h, m) = one("changed").await;
    let stop = format!("{SERVER}/stop");
    h.rig.call("POST", &stop, "").await;
    assert_eq!(published(&h), 0);
    card(&h).await;
    let mut edit = settings(&server());
    edit["mtu"] = json!(1400);
    assert_eq!(h.rig.call("PUT", SERVER, &edit.to_string()).await.0, 204);
    assert_eq!(published(&h), 0);
    assert_eq!(h.rig.call("POST", &format!("{SERVER}/start"), "").await.0, 204);
    assert_eq!(published(&h), 1);
    online(&h);
    h.rig.call("GET", LIVE, "").await;
    assert_eq!(published(&h), 2);
    h.rig.call("GET", LIVE, "").await;
    assert_eq!(published(&h), 2);
    assert_eq!(m.stop().await, exit::OK);
}
