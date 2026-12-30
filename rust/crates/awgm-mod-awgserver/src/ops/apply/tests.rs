//! «Применить заново» и «Восстановить» через ручку модуля.

use awgm_net::wgnl::PeerStat;
use awgm_proto::exit;
use awgm_proto::log::take_lines;
use awgm_proto::ndms::IfaceOut;
use serde_json::{Value, json};

use crate::fixtures::{iface, ours, owned, server};
use crate::testrig::{Keenetic, ONE, SERVER, exit_iface, laptop};

const APPLY: &str = "/api/m/awgserver/servers/s-0a1b2c3d/apply";
const NET: &str = "192.168.77.0/24";

/// Запись со всем, что модуль ставит: NAT на выход, сегмент, политика, два клиента — один с сетью, другой выключен.
fn record() -> Value {
    let mut s = server();
    s["policy"] = json!("Policy0");
    s["peers"][0]["remoteSubnets"] = json!([NET]);
    let mut off = s["peers"][0].clone();
    for (field, value) in [("id", json!("p-2")), ("name", json!("Дача")), ("publicKey", json!("OFF-PUBLIC")), ("address", json!("10.8.0.3"))] {
        off[field] = value;
    }
    (off["enabled"], off["remoteSubnets"]) = (json!(false), json!([]));
    s["peers"].as_array_mut().unwrap().push(off);
    s
}

/// Роутер без интерфейса сервера.
async fn bare(name: &str, record: Value) -> Keenetic {
    let ifaces = vec![iface("Bridge0", "Bridge", "", "192.168.1.1", "255.255.255.0"), exit_iface("PPPoE0")];
    let h = Keenetic::new(name, ifaces).await.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard7", "nwg8")}));
    h.stand().egress = json!({"nat": false, "static": []});
    h.stand().rci.insert("show/ip/policy", json!({"Policy0": {}}));
    h
}

/// Роутер, уже приведённый к записи: `Wireguard0`, журнал запросов — дальше `usize`.
async fn applied(name: &str, record: Value) -> (Keenetic, awgm_devkit::rig::Running, usize) {
    let h = bare(name, record).await;
    let m = h.started().await;
    assert_eq!(apply(&h).await, (200, clean()));
    let sent = h.writes().len();
    (h, m, sent)
}

async fn apply(h: &Keenetic) -> (u16, Value) {
    h.rig.call("POST", APPLY, "").await
}

fn clean() -> Value {
    json!({"dropped": [], "left": []})
}

async fn state(h: &Keenetic) -> Value {
    h.rig.call("GET", SERVER, "").await.1["state"].clone()
}

/// Ушедшие команды с `from`-й, без метода и пути; `PUT` — с последним звеном пути.
fn told(h: &Keenetic, from: usize) -> Vec<String> {
    let short = |w: &String| w.replace("POST /ndms/write ", "").replace("PUT /ndms/interfaces/Wireguard0/", "");
    h.writes()[from..].iter().map(short).collect()
}

/// Набор доступа и ключи уходят всегда: сравнить их модулю не с чем.
const KEY: &str = r#"[{"interface":{"Wireguard0":{"wireguard":{"private-key":"SERVER-PRIVATE"}}}}]"#;

/// PSK стоящих клиентов — с именем (B18).
fn psk(peers: &[(&str, &str)]) -> String {
    let peer = |(key, name): &(&str, &str)| {
        json!({"interface": {"Wireguard0": {"wireguard": {"peer": [{"key": key, "comment": name, "preshared-key": "PEER-PSK"}]}}}})
    };
    peers.iter().map(peer).collect::<Value>().to_string()
}

fn acl(from: &[&str]) -> String {
    let pairs: Vec<_> = from.iter().map(|f| json!({"from": f, "to": "192.168.1.0/24"})).collect();
    format!("acl {}", json!({"permit": pairs}))
}

fn pair(address: &str, mask: &str) -> Value {
    json!({"address": address, "mask": mask})
}

/// Настройки, пиры, маршруты, доступ и привязки на роутере.
fn stands(h: &Keenetic) -> Value {
    let mut stand = h.stand();
    let routes = stand.routes().clone();
    let mut peers = stand.peers["Wireguard0"].clone();
    peers.iter_mut().for_each(|p| p["allow-ips"].as_array_mut().unwrap().sort_by_key(Value::to_string));
    json!([stand.conf["Wireguard0"], peers, routes, stand.acl["Wireguard0"], stand.bound["Wireguard0"], stand.asc["Wireguard0"]])
}

// B26: интерфейса нет — создан с ключом и клиентами из записи, `up` последним; новый `link` и выходы — в записи, id и
// ключи прежние. Мутации: ключ новый; пиры, PSK или выключенность потеряны; `link` старый; нет `up` или он раньше
// привязок; выходы не записаны: красный.
#[tokio::test]
async fn apply_b26_restores_a_missing_server() {
    let h = bare("restore", record()).await;
    let m = h.started().await;
    assert_eq!(state(&h).await, "missing");
    take_lines();
    assert_eq!(apply(&h).await, (200, clean()));
    let own = |settings: Value| json!({"interface": {"Wireguard0": settings}});
    let peer = |p: Value| own(json!({"wireguard": {"peer": [p]}}));
    let host = "255.255.255.255";
    let new = |key: &str, name: &str, address: &str| {
        peer(json!({"key": key, "connect": true, "comment": name, "preshared-key": "PEER-PSK", "allow-ips": [pair(address, host)]}))
    };
    let writes = h.writes();
    assert_eq!(writes[0], format!("POST /ndms/interfaces {}", json!({"class": "Wireguard", "ownId": "s-0a1b2c3d", "description": "Дом"})));
    let asc = awgm_proto::asc::body(&crate::fixtures::record(server()).asc).unwrap();
    let settings = json!([
        own(json!({"security-level": {"private": true}})),
        own(json!({"wireguard": {"listen-port": {"port": 51820}}})),
        own(json!({"ip": {"address": pair("10.8.0.1", "255.255.255.0")}})),
        own(json!({"ip": {"mtu": 1376, "tcp": {"adjust-mss": {"pmtu": true}}}})),
        own(json!({"wireguard": {"private-key": "SERVER-PRIVATE"}})),
        own(json!({"wireguard": {"asc": asc}})),
    ]);
    let peers = json!([
        new("PEER-PUBLIC", "Ноутбук", "10.8.0.2"),
        peer(json!({"key": "PEER-PUBLIC", "allow-ips": [pair("192.168.77.0", "255.255.255.0")], "comment": "Ноутбук"})),
        new("OFF-PUBLIC", "Дача", "10.8.0.3"),
        peer(json!({"key": "OFF-PUBLIC", "connect": false, "comment": "Дача"})),
    ]);
    let route = json!([{"ip": {"route": {"network": "192.168.77.0", "mask": "255.255.255.0", "interface": "Wireguard0", "auto": true, "comment": "awgm-peer:PEER-PUB"}}}]);
    let exit = json!([{"ip": {"static": {"interface": "Wireguard0", "to-interface": "PPPoE0"}}}]);
    let policy = json!([{"ip": {"hotspot": {"policy": {"interface": "Wireguard0", "policy": "Policy0"}}}}]);
    let want = [settings.to_string(), peers.to_string(), route.to_string(), acl(&["10.8.0.0/24", NET]), exit.to_string(), policy.to_string()];
    assert_eq!(told(&h, 1)[..6], want);
    assert_eq!(told(&h, 7), [json!([own(json!({"up": true}))]).to_string()]);
    let mut link = owned("Wireguard0", "nwg1");
    link["staticNat"] = json!(["PPPoE0"]);
    assert_eq!(h.file(), json!({"schema": 1, "servers": [record()], "owned": {"s-0a1b2c3d": link}}));
    assert_eq!(state(&h).await, "running");
    assert_eq!(h.rig.events().last().unwrap()["reason"], "applied");
    let lines = take_lines().join("\n");
    assert!(lines.contains("приведён к записи: Wireguard0") && !lines.contains("PEER-PSK"), "{lines}");
    assert_eq!(m.stop().await, exit::OK);
}

// B26: роутер совпадает с записью — кроме ключей и набора доступа не послано ничего, файл не переписан, выключенный
// сервер не включается. Мутации: `Stands::read` не узнаёт поле; пиры, маршруты или имя шлются всегда; `up` у
// существующего: красный.
#[tokio::test]
async fn apply_b26_sends_nothing_that_stands() {
    let (h, m, sent) = applied("same", record()).await;
    assert_eq!(h.rig.call("POST", &format!("{SERVER}/stop"), "").await.0, 204);
    let (before, written) = (stands(&h), awgm_devkit::rig::mtime(&h.rig.data()));
    assert_eq!(apply(&h).await, (200, clean()));
    let keys = psk(&[("PEER-PUBLIC", "Ноутбук"), ("OFF-PUBLIC", "Дача")]);
    assert_eq!(told(&h, sent + 1), [KEY.to_owned(), keys, acl(&["10.8.0.0/24", NET])]);
    assert_eq!((stands(&h), awgm_devkit::rig::mtime(&h.rig.data())), (before, written));
    assert_eq!(state(&h).await, "stopped");
    assert_eq!(m.stop().await, exit::OK);
}

// B26, B18: разошедшееся вернулось: настройки, имя, пиры, сети, маршруты, NAT, политика, доступ. Мутация: любая
// часть `bring` снята → красный.
#[tokio::test]
async fn apply_b26_brings_the_difference() {
    let (h, m, sent) = applied("drift", record()).await;
    let before = stands(&h);
    {
        let mut stand = h.stand();
        let conf = stand.conf.get_mut("Wireguard0").unwrap();
        conf["wireguard"]["listen-port"]["port"] = json!(1);
        conf["ip"] = json!({"mtu": "1300", "address": pair("10.8.9.1", "255.255.255.0")});
        conf["security-level"] = json!({"public": true});
        stand.asc.get_mut("Wireguard0").unwrap()["jc"] = json!(9);
        let peers = stand.peers.get_mut("Wireguard0").unwrap();
        // Первый пир: чужая сеть вместо своей, имя стёрто, выключен. Второго нет.
        *peers = vec![json!({"key": "PEER-PUBLIC", "allow-ips": [pair("10.8.0.9", "255.255.255.255")], "comment": "", "connect": {"no": true}})];
        stand.routes().clear();
        stand.routes().push(json!({"network": "192.168.70.0", "mask": "255.255.255.0", "interface": "Wireguard0", "comment": "awgm-peer:GONE"}));
        stand.bound.insert("Wireguard0".into(), json!({"nat": false, "static": []}));
        stand.acl.clear();
        let iface = stand.ifaces.iter_mut().find(|i| i.id == "Wireguard0").unwrap();
        iface.description = iface.description.replace("Дом", "Чужое имя");
    }
    assert_eq!(apply(&h).await, (200, clean()));
    assert_eq!(stands(&h), before);
    assert!(h.stand().ifaces.iter().any(|i| i.description.starts_with("Дом [")));
    assert!(told(&h, sent).iter().all(|w| !w.contains(r#""up""#)));
    assert_eq!(m.stop().await, exit::OK);
}

// B42: сеть клиента, занятая к этому времени, не ставится, снимается с роутера, уходит из записи и названа;
// остальные — на месте. Мутации: занятость не смотрится; сеть остаётся в записи; своя подсеть или своя сеть —
// занятая; не названа: красный.
#[tokio::test]
async fn apply_b42_an_occupied_net_is_dropped_and_named() {
    let mut wanted = record();
    wanted["peers"][0]["remoteSubnets"] = json!([NET, "192.168.78.0/24"]);
    let (h, m, _) = applied("occupied", wanted.clone()).await;
    h.stand().rci.insert("show/ip/route", json!([
        {"destination": NET, "interface": "PPPoE0"},
        {"destination": "192.168.78.0/24", "interface": "Wireguard0"},
    ]));
    let (status, answer) = apply(&h).await;
    assert_eq!(status, 200, "{answer}");
    let note = &answer["dropped"][0];
    assert_eq!(json!([answer["dropped"].as_array().unwrap().len(), note["what"], note["name"], note["peer"]]), json!([1, "subnet", NET, "Ноутбук"]));
    assert!(note["message"].as_str().unwrap().contains("PPPoE0"), "{answer}");
    wanted["peers"][0]["remoteSubnets"] = json!(["192.168.78.0/24"]);
    assert_eq!(h.file()["servers"][0], wanted);
    let routes: Vec<_> = h.stand().routes().iter().map(|r| r["network"].clone()).collect();
    assert_eq!(routes, ["192.168.78.0"]);
    let peers = json!(h.stand().peers["Wireguard0"]).to_string();
    assert!(peers.contains("192.168.78.0") && !peers.contains("192.168.77.0"), "{peers}");
    assert!(!h.stand().acl["Wireguard0"].to_string().contains(NET));
    assert!(h.lists_are_fresh());
    assert_eq!(m.stop().await, exit::OK);
}

// B26: поставленное человеком — NAT, выход, политика, пир, маршрут — не тронуто и названо; то же самое, поставленное
// неудавшейся правкой модуля, снимается. Мутации: лишнее снимается всегда; `tried` не помнится или не смотрится; не
// названо: красный.
#[tokio::test]
async fn apply_b26_leaves_what_a_person_set() {
    let mut plain = server();
    plain["nat"] = json!("none");
    let (h, m, sent) = applied("person", plain).await;
    let extra = json!({"nat": true, "static": ["PPPoE0"], "policy": "Policy0"});
    h.stand().bound.insert("Wireguard0".into(), extra.clone());
    h.stand().peers.get_mut("Wireguard0").unwrap().push(json!({"key": "HUMAN", "allow-ips": [], "comment": "Сосед"}));
    let route = json!({"network": "192.168.90.0", "mask": "255.255.255.0", "interface": "Wireguard0", "comment": "вручную"});
    h.stand().routes().push(route.clone());
    let (status, answer) = apply(&h).await;
    assert_eq!((status, &answer["dropped"]), (200, &json!([])));
    let left: Vec<_> = answer["left"].as_array().unwrap().iter().map(|n| json!([n["what"], n["name"]])).collect();
    assert_eq!(left, [json!(["peer", "Сосед"]), json!(["nat", "ip nat"]), json!(["policy", "Policy0"])]);
    assert_eq!(told(&h, sent), [KEY.to_owned(), psk(&[("PEER-PUBLIC", "Ноутбук")]), acl(&["10.8.0.0/24"])]);

    // Правка поставила NAT и политику, а MTU роутер не взял.
    h.stand().bound.insert("Wireguard0".into(), json!({"nat": false, "static": []}));
    h.stand().refuse = vec![("\"mtu\"", 502)];
    let mut body = crate::testrig::settings(&h.file()["servers"][0]);
    (body["nat"], body["policy"], body["mtu"]) = (json!("full"), json!("Policy0"), json!(1400));
    assert_eq!(h.rig.call("PUT", SERVER, &body.to_string()).await.0, 502);
    h.stand().refuse.clear();
    assert_eq!(state(&h).await, "mismatch");
    assert_eq!(h.stand().bound["Wireguard0"], json!({"nat": true, "static": [], "policy": "Policy0"}));
    assert_eq!(apply(&h).await.0, 200);
    assert_eq!(h.stand().bound["Wireguard0"], json!({"nat": false, "static": []}));
    assert_eq!((state(&h).await, h.stand().routes().clone()), (json!("running"), vec![route]));
    assert_eq!(m.stop().await, exit::OK);
}

// B5, B25: 504 — «не совпадает с записью», повтора и отката нет, файл прежний; удавшееся «Применить заново» отметку
// снимает. Мутации: команда повторяется; `halted` снят; отметка остаётся или снимается при отказе: красный.
#[tokio::test]
async fn apply_b5_an_unanswered_command_is_not_repeated() {
    let (h, m, sent) = applied("late", record()).await;
    let file = h.file();
    h.stand().refuse = vec![("private-key", 504)];
    let (status, answer) = apply(&h).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (504, Some("settings")), "{answer}");
    assert!(!answer.to_string().contains("SERVER-PRIVATE"), "{answer}");
    assert_eq!(told(&h, sent), [KEY]);
    assert_eq!((h.file(), state(&h).await), (file, json!("mismatch")));
    h.stand().refuse.clear();
    assert_eq!(apply(&h).await.0, 200);
    assert_eq!(state(&h).await, "running");
    assert_eq!(m.stop().await, exit::OK);
}

// B26, B8: отказ после создания снимает созданное; отказ самого создания не снимает ничего: 409 — живой сервер,
// которого не было в списке. Без ключа или с занятой подсетью — ни одной команды. Мутации: созданное остаётся;
// при 409 интерфейс удалён; ключ не смотрится; подсеть не сверяется: красный.
#[tokio::test]
async fn apply_b26_a_failed_restore_leaves_nothing() {
    let h = bare("failed", record()).await;
    let m = h.started().await;
    let file = h.file();
    h.stand().refuse = vec![("PEER-PSK", 502)];
    let (status, answer) = apply(&h).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (502, Some("peer")), "{answer}");
    assert!(!answer.to_string().contains("PEER-PSK"), "{answer}");
    assert_eq!(h.writes().last().unwrap(), "DELETE /ndms/interfaces/Wireguard0");
    assert_eq!((h.file(), state(&h).await), (file.clone(), json!("missing")));

    let sent = h.writes().len();
    h.stand().refuse = vec![("POST /ndms/interfaces", 409)];
    let (status, answer) = apply(&h).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (409, Some("interface")), "{answer}");
    assert_eq!(h.writes().len(), sent + 1);
    h.stand().refuse = vec![("POST /ndms/interfaces", 504)];
    assert!(apply(&h).await.1["message"].as_str().unwrap().contains("проверьте список WireGuard"));

    h.stand().refuse.clear();
    h.stand().rci.insert("show/ip/route", json!([{"destination": "10.8.0.0/16", "interface": "PPPoE0"}]));
    let sent = h.writes().len();
    assert_eq!(apply(&h).await.1["code"], "awgserver.subnet_occupied");
    assert_eq!((h.writes().len(), h.file()), (sent, file));
    assert_eq!(m.stop().await, exit::OK);

    let mut keyless = record();
    keyless["privateKey"] = json!("");
    let h = bare("keyless", keyless).await;
    let m = h.started().await;
    let (status, answer) = apply(&h).await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.no_private_key")));
    assert_eq!(h.writes(), [""; 0]);
    assert_eq!(h.rig.call("POST", "/api/m/awgserver/servers/s-00000009/apply", "").await.0, 404);
    assert_eq!(m.stop().await, exit::OK);
}

// B26, L7: интерфейс с меткой сервера под другим номером — он и есть: нового не создаётся, `link` обновлён; чужой
// под номером из записи не тронут; имя устройства неизвестно — отказ без команд. Мутации: метка не ищется; `link`
// старый; пустое имя устройства в записи: красный.
#[tokio::test]
async fn apply_b26_finds_the_server_by_its_label() {
    let h = bare("label", server()).await;
    let moved = ours("Wireguard0", "Дом", "s-0a1b2c3d", "10.8.0.1");
    h.stand().ifaces.push(iface("Wireguard7", "Wireguard", "VPN", "10.99.0.1", "255.255.255.0"));
    h.stand().ifaces.push(IfaceOut { kernel: None, ..moved.clone() });
    let m = h.started().await;
    assert_eq!(apply(&h).await.0, 503);
    assert_eq!(h.writes(), [""; 0]);
    h.stand().ifaces.pop();
    h.stand().ifaces.push(IfaceOut { kernel: Some("nwg1".into()), ..moved });
    assert_eq!(apply(&h).await, (200, clean()));
    assert_eq!(h.file()["owned"]["s-0a1b2c3d"]["link"], json!({"ndms": "Wireguard0", "kernel": "nwg1"}));
    assert!(h.writes().iter().all(|w| !w.contains("Wireguard7") && !w.starts_with("POST /ndms/interfaces")), "{:?}", h.writes());
    assert_eq!(m.stop().await, exit::OK);
}

// B26, B24а, B24, B23: политики, сегмента или выхода на роутере нет — остальное применено, они названы, запись их
// помнит. Мутации: пропавшая политика — отказ или команда; `missing` не назван: красный.
#[tokio::test]
async fn apply_b26_names_what_the_router_lacks() {
    let mut wanted = record();
    (wanted["policy"], wanted["lanSegments"]) = (json!("Policy9"), json!(["Bridge0", "Bridge9"]));
    let h = bare("lacks", wanted.clone()).await;
    h.stand().ifaces.pop();
    let m = h.started().await;
    let (status, answer) = apply(&h).await;
    let dropped: Vec<_> = answer["dropped"].as_array().unwrap().iter().map(|n| json!([n["what"], n["name"]])).collect();
    assert_eq!((status, dropped), (200, vec![json!(["nat", "internet-only"]), json!(["policy", "Policy9"]), json!(["segment", "Bridge9"])]));
    assert!(h.writes().iter().all(|w| !w.contains("Policy9")));
    assert_eq!((h.file()["servers"][0].clone(), state(&h).await), (wanted, json!("running")));
    assert_eq!(m.stop().await, exit::OK);
}

// B30: счётчики читаются до первой команды: пир, которого ставят заново, увиденного не теряет. Мутация: чтение
// после команд или без него → красный.
#[tokio::test]
async fn apply_b30_reads_the_counters_first() {
    let mut keyed = server();
    keyed["peers"][0]["publicKey"] = json!("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=");
    let (h, m, _) = applied("counters", keyed).await;
    let seen = |rx: u64| vec![PeerStat { public_key: [1; 32], endpoint: None, last_handshake: Some(1000), rx, tx: 0, allowed_ips: vec![] }];
    h.wg.set("nwg1", seen(150));
    let wg = h.wg.clone();
    // Любая команда обнуляет.
    h.rig.fake.on("POST", "/ndms/write", move |_| wg.set("nwg1", seen(0)));
    h.stand().peers.get_mut("Wireguard0").unwrap().clear();
    assert_eq!(apply(&h).await.0, 200);
    h.wg.set("nwg1", seen(5));
    let (_, card) = h.rig.call("GET", SERVER, "").await;
    assert_eq!(card["peers"][0]["rx"], 155);
    assert_eq!(h.stand().peers["Wireguard0"].len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B26, B19, B18: клиент, которого на роутере нет, после «Применить заново» снова правится; стёртое имя возвращается.
// Мутации: недостающий пир не ставится; имя не сверяется: красный.
#[tokio::test]
async fn apply_b26_returns_a_lost_client() {
    let (h, m, _) = applied("lost", server()).await;
    h.stand().peers.insert("Wireguard0".into(), vec![laptop("OTHER", "10.8.0.77")]);
    let edit = async || h.rig.call("PUT", ONE, r#"{"address":"10.8.0.5"}"#).await.0;
    assert_eq!(edit().await, 409);
    assert_eq!(apply(&h).await.0, 200);
    assert_eq!(edit().await, 204);
    h.stand().peers.get_mut("Wireguard0").unwrap()[1]["comment"] = json!("");
    assert_eq!(apply(&h).await.0, 200);
    assert_eq!(h.stand().peers["Wireguard0"][1]["comment"], "Ноутбук");
    assert_eq!(m.stop().await, exit::OK);
}

// B26, B18, B28: испорченный PSK возвращается, имя, адрес и выключенность клиента на месте; клиенту без PSK в записи
// его не шлют. Мутации: PSK не шлётся; без имени; только включённым; снимается, когда в записи его нет: красный.
#[tokio::test]
async fn apply_b26_returns_the_shared_key() {
    let mut wanted = record();
    let mut adopted = wanted["peers"][0].clone();
    for (field, value) in [("id", "p-3"), ("name", "Принятый"), ("publicKey", "ADOPTED"), ("address", "10.8.0.4")] {
        adopted[field] = json!(value);
    }
    adopted["remoteSubnets"] = json!([]);
    adopted.as_object_mut().unwrap().remove("presharedKey");
    wanted["peers"].as_array_mut().unwrap().push(adopted);
    let (h, m, sent) = applied("psk", wanted).await;
    h.stand().peers.get_mut("Wireguard0").unwrap()[2]["preshared-key"] = json!("HUMAN-PSK");
    let before = stands(&h);
    for at in [0, 1] {
        h.stand().peers.get_mut("Wireguard0").unwrap()[at]["preshared-key"] = json!("BROKEN");
    }
    assert_eq!(apply(&h).await, (200, clean()));
    let sorted = |mut all: Value| {
        all[1].as_array_mut().unwrap().sort_by_key(|p| p["key"].to_string());
        all
    };
    assert_eq!(sorted(stands(&h)), sorted(before));
    assert_eq!(told(&h, sent)[1], psk(&[("PEER-PUBLIC", "Ноутбук"), ("OFF-PUBLIC", "Дача")]));
    assert_eq!(m.stop().await, exit::OK);
}

// B12: маскировка молча не применилась — сервер без обфускации не остаётся. Мутация: сверка снята → красный.
#[tokio::test]
async fn apply_b12_checks_the_masking() {
    let h = bare("deaf", server()).await;
    h.stand().deaf_to_asc = true;
    let m = h.started().await;
    let (status, answer) = apply(&h).await;
    assert_eq!((status, answer["code"].as_str()), (502, Some("awgserver.asc_not_applied")));
    assert_eq!(state(&h).await, "missing");
    assert_eq!(m.stop().await, exit::OK);
}
